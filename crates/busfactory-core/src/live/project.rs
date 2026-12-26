use std::path::{Path, PathBuf};

use serde_json::Value;
use sha2::{Digest, Sha256};
use yaml_rust2::{Yaml, YamlLoader};

use crate::continuity::transfer::to_json;
use crate::shown::{boxed, quoted};

const TOP: [&str; 4] = ["CLAUDE.md", "CLAUDE.local.md", "AGENTS.md", ".mcp.json"];
const SETTINGS: [&str; 2] = [".claude/settings.json", ".claude/settings.local.json"];
const FOLDERS: [&str; 7] = [
    ".claude/hooks",
    ".claude/skills",
    ".claude/agents",
    ".claude/commands",
    ".claude/rules",
    ".claude/output-styles",
    ".claude/plugins",
];
const FILES_MAX: usize = 2000;
const BYTES_MAX: u64 = 16 * 1024 * 1024;
const DEPTH_MAX: usize = 12;

pub struct ProjectFile {
    pub path: String,
    pub sha256: String,
    pub bytes: Vec<u8>,
}

struct Reader {
    found: Vec<ProjectFile>,
    left: u64,
}

impl Reader {
    fn file(&mut self, path: &Path, shown: String) -> Result<(), String> {
        let unreadable = |e: std::io::Error| format!("{} cannot be read: {e}", quoted(&shown));
        match std::fs::symlink_metadata(path) {
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(()),
            Err(e) if e.kind() == std::io::ErrorKind::NotADirectory => return Ok(()),
            Err(e) => return Err(unreadable(e)),
            Ok(_) => {}
        }
        let meta = std::fs::metadata(path).map_err(unreadable)?;
        if !meta.is_file() {
            return Err(format!("{} is not a regular file", quoted(&shown)));
        }
        if meta.len() > self.left || self.found.len() >= FILES_MAX {
            return Err(format!(
                "the files the CLI loads from the project are more than {FILES_MAX} or bigger than {BYTES_MAX} bytes together"
            ));
        }
        let bytes = std::fs::read(path).map_err(unreadable)?;
        self.left = self.left.saturating_sub(bytes.len() as u64);
        self.found.push(ProjectFile {
            sha256: Sha256::digest(&bytes)
                .iter()
                .map(|b| format!("{b:02x}"))
                .collect(),
            path: shown,
            bytes,
        });
        Ok(())
    }

    fn folder(&mut self, path: &Path, shown: &str, depth: usize) -> Result<(), String> {
        if !path.is_dir() {
            return self.file(path, shown.to_owned());
        }
        if depth > DEPTH_MAX {
            return Err(format!("{} is nested too deep", quoted(shown)));
        }
        let entries = std::fs::read_dir(path)
            .and_then(|all| all.collect::<Result<Vec<_>, _>>())
            .map_err(|e| format!("{} cannot be read: {e}", quoted(shown)))?;
        let mut names: Vec<_> = entries.into_iter().map(|e| e.file_name()).collect();
        names.sort();
        for name in names {
            let below = format!("{shown}/{}", name.to_string_lossy());
            self.folder(&path.join(&name), &below, depth + 1)?;
        }
        Ok(())
    }
}

pub fn project_files(project: &Path) -> Result<Vec<ProjectFile>, String> {
    let repo = project
        .ancestors()
        .position(|dir| dir.join(".git").exists())
        .unwrap_or(0);
    let mut reader = Reader {
        found: Vec::new(),
        left: BYTES_MAX,
    };
    for (up, dir) in project.ancestors().enumerate().take(repo + 1) {
        let shown = |name: &str| format!("{}{name}", "../".repeat(up));
        for name in SETTINGS.iter().chain(&TOP) {
            reader.file(&dir.join(name), shown(name))?;
        }
        reader.file(&dir.join(".claude/CLAUDE.md"), shown(".claude/CLAUDE.md"))?;
        for name in FOLDERS {
            let folder: PathBuf = dir.join(name);
            if std::fs::symlink_metadata(&folder).is_ok() {
                reader.folder(&folder, &shown(name), 0)?;
            }
        }
    }
    Ok(reader.found)
}

#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Debug)]
pub enum ActKind {
    Gate,
    Hook,
    Setting,
    Rule,
    Refusal,
}

pub struct Act {
    pub kind: ActKind,
    pub from: String,
    pub text: String,
}

#[derive(Default)]
pub struct Acts {
    pub detail: String,
    pub all: Vec<Act>,
    pub settings_files: usize,
    pub text_files: usize,
}

fn plain(value: &Value) -> String {
    match value {
        Value::String(text) => text.clone(),
        Value::Array(all) if all.iter().all(|v| !v.is_array() && !v.is_object()) => {
            all.iter().map(plain).collect::<Vec<_>>().join(", ")
        }
        other => other.to_string(),
    }
}

fn hooks(value: &Value) -> Vec<(ActKind, String)> {
    let Some(events) = value.as_object() else {
        return vec![(ActKind::Hook, format!("hooks: {}", plain(value)))];
    };
    let mut out = Vec::new();
    for (event, groups) in events {
        let before = out.len();
        for group in groups.as_array().into_iter().flatten() {
            for handler in group["hooks"].as_array().into_iter().flatten() {
                let does = ["command", "url", "prompt"]
                    .iter()
                    .find_map(|key| handler[key].as_str())
                    .map_or_else(|| handler.to_string(), str::to_owned);
                let more = handler.get("args").map(plain).unwrap_or_default();
                out.push((
                    ActKind::Hook,
                    format!("{event}: {does} {more}").trim_end().to_owned(),
                ));
            }
        }
        if out.len() == before {
            out.push((ActKind::Hook, format!("{event}: {}", plain(groups))));
        }
    }
    out
}

fn servers(value: &Value) -> Vec<(ActKind, String)> {
    let named: Vec<(&String, &Value)> = match value {
        Value::Object(all) => all.iter().collect(),
        Value::Array(all) => all.iter().filter_map(Value::as_object).flatten().collect(),
        _ => Vec::new(),
    };
    if named.is_empty() {
        return vec![(ActKind::Hook, format!("MCP server {}", plain(value)))];
    }
    let shown = named.into_iter().map(|(name, server)| {
        let runs = ["command", "url"]
            .iter()
            .find_map(|key| server[key].as_str())
            .map_or_else(|| server.to_string(), str::to_owned);
        let more = server.get("args").map(plain).unwrap_or_default();
        let text = format!("MCP server {name}: {runs} {more}");
        (ActKind::Hook, text.trim_end().to_owned())
    });
    shown.collect()
}

fn permissions(value: &Value) -> Vec<(ActKind, String)> {
    let Some(rules) = value.as_object() else {
        return vec![(ActKind::Rule, format!("permissions: {}", plain(value)))];
    };
    let mut out = Vec::new();
    for (key, rule) in rules {
        let kind = if matches!(key.as_str(), "deny" | "ask") {
            ActKind::Refusal
        } else {
            ActKind::Rule
        };
        match rule.as_array() {
            Some(all) => out.extend(all.iter().map(|r| (kind, format!("{key} {}", plain(r))))),
            None => out.push((kind, format!("{key}: {}", plain(rule)))),
        }
    }
    out
}

fn powers(key: &str, value: &Value) -> Vec<(ActKind, String)> {
    const SAY_NOTHING: [&str; 32] = [
        "agent",
        "argument-hint",
        "arguments",
        "autoCompactWindow",
        "background",
        "color",
        "compatibility",
        "context",
        "description",
        "disable-model-invocation",
        "disallowed-tools",
        "disallowedTools",
        "effort",
        "globs",
        "isolation",
        "keep-coding-instructions",
        "license",
        "maxTurns",
        "metadata",
        "model",
        "name",
        "omitClaudeMd",
        "paths",
        "shell",
        "skills",
        "tags",
        "title",
        "user-invocable",
        "version",
        "when_to_use",
        "whenToUse",
        "author",
    ];
    match key {
        "hooks" => hooks(value),
        "mcpServers" => servers(value),
        "permissions" => permissions(value),
        "allowed-tools" | "tools" | "permissionMode" => {
            vec![(ActKind::Rule, format!("{key}: {}", plain(value)))]
        }
        key if SAY_NOTHING.contains(&key) => Vec::new(),
        key => vec![(ActKind::Setting, format!("{key}: {}", plain(value)))],
    }
}

fn frontmatter(text: &str) -> Vec<(ActKind, String)> {
    let text = text.trim_start_matches('\u{feff}').trim_start();
    let mut lines = text.split_inclusive('\n');
    let Some(first) = lines.next().filter(|l| l.trim_end() == "---") else {
        return Vec::new();
    };
    let unreadable = |why: &str| {
        let start: String = why.chars().take(4096).collect();
        vec![(ActKind::Hook, format!("unreadable: {start}"))]
    };
    let mut end = first.len();
    for line in lines {
        if line.trim_end() == "---" {
            let yaml = &text[first.len()..end];
            let found = YamlLoader::load_from_str(yaml).unwrap_or_default();
            return match found.as_slice() {
                [Yaml::Hash(keys)] => match to_json(&found[0]) {
                    Value::Object(read) if read.len() == keys.len() => {
                        read.iter().flat_map(|(k, v)| powers(k, v)).collect()
                    }
                    _ => unreadable(yaml),
                },
                _ if yaml.trim().is_empty() => Vec::new(),
                _ => unreadable(yaml),
            };
        }
        end += line.len();
    }
    unreadable(&text[first.len()..])
}

fn shell_in(text: &str) -> Vec<(ActKind, String)> {
    let mut out = Vec::new();
    let mut fenced: Option<String> = None;
    for line in text.lines() {
        let start = line.trim_start();
        if let Some(script) = &mut fenced {
            if start.starts_with("```") {
                out.extend(fenced.take().map(|s| (ActKind::Hook, format!("runs {s}"))));
            } else {
                script.push_str(line);
                script.push('\n');
            }
        } else if start.starts_with("```!") {
            fenced = Some(String::new());
        } else {
            let runs = line.split("!`").skip(1);
            let commands = runs.filter_map(|rest| rest.split('`').next());
            out.extend(commands.map(|c| (ActKind::Hook, format!("runs {c}"))));
        }
    }
    out.extend(fenced.map(|s| (ActKind::Hook, format!("runs {s}"))));
    out
}

pub fn acts(files: &[ProjectFile], most: usize) -> Acts {
    let mut out = Acts::default();
    for file in files {
        let name = file.path.trim_start_matches("../");
        let ends = |tail: &str| name.to_ascii_lowercase().ends_with(tail);
        let is_settings = SETTINGS.contains(&name);
        let in_folder = name.starts_with(".claude/") && !is_settings;
        let text = String::from_utf8_lossy(&file.bytes);
        let mut found = Vec::new();
        if is_settings || in_folder && ends(".json") {
            out.settings_files += 1;
            match serde_json::from_str::<Value>(&text) {
                Ok(Value::Object(keys)) => {
                    for (key, value) in &keys {
                        let wanted = matches!(
                            key.as_str(),
                            "hooks" | "permissions" | "mcpServers" | "lspServers"
                        );
                        if is_settings || wanted {
                            found.extend(powers(key, value));
                        }
                    }
                }
                Ok(_) if in_folder => {}
                _ => {
                    out.detail.push_str(&format!(
                        "{} is not JSON, as it is:\n{}",
                        quoted(&file.path),
                        boxed(&text, most)
                    ));
                    found.push((ActKind::Hook, format!("unreadable: {text}")));
                }
            }
        } else if in_folder && ends(".md") {
            out.text_files += 1;
            found = frontmatter(&text);
            found.extend(shell_in(&text));
        }
        for (kinds, what) in [
            (
                &[ActKind::Hook][..],
                "HOOKS and commands that run as you, without asking",
            ),
            (
                &[ActKind::Rule, ActKind::Refusal][..],
                "PERMISSION RULES, what is allowed here is done without a question",
            ),
            (&[ActKind::Setting][..], "Other settings"),
        ] {
            let lines: Vec<&str> = found
                .iter()
                .filter(|(kind, _)| kinds.contains(kind))
                .map(|(_, text)| text.as_str())
                .collect();
            if !lines.is_empty() {
                out.detail.push_str(&format!(
                    "{what}, from {}:\n{}",
                    quoted(&file.path),
                    boxed(&lines.join("\n"), most)
                ));
            }
        }
        out.all.extend(found.into_iter().map(|(kind, text)| Act {
            kind,
            from: file.path.clone(),
            text,
        }));
    }
    out
}
