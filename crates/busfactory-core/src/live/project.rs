use std::path::{Path, PathBuf};

use serde_json::Value;
use sha2::{Digest, Sha256};
use yaml_rust2::{Yaml, YamlLoader};

use crate::continuity::transfer::to_json;
use crate::shown::{boxed, quoted};

const TOP: [&str; 4] = ["CLAUDE.md", "CLAUDE.local.md", "AGENTS.md", ".mcp.json"];
const SETTINGS: [&str; 2] = [".claude/settings.json", ".claude/settings.local.json"];
const FROM_MAIN: [&str; 3] = [".claude/skills", ".claude/agents", ".claude/commands"];
const FOLDERS: [&str; 7] = [
    ".claude/hooks",
    FROM_MAIN[0],
    FROM_MAIN[1],
    FROM_MAIN[2],
    ".claude/rules",
    ".claude/output-styles",
    ".claude/plugins",
];
const FILES_MAX: usize = 2000;
const BYTES_MAX: u64 = 16 * 1024 * 1024;
const DEPTH_MAX: usize = 12;
pub const PROJECT_ENTRIES: usize = 500_000;

pub struct ProjectFile {
    pub path: String,
    pub name: String,
    pub sha256: String,
    pub bytes: Vec<u8>,
}

fn hash(bytes: &[u8]) -> String {
    let sum = Sha256::digest(bytes);
    sum.iter().map(|b| format!("{b:02x}")).collect()
}

struct Reader {
    found: Vec<ProjectFile>,
    left: u64,
    entries: usize,
    most: usize,
}

impl Reader {
    fn file(&mut self, dir: &Path, at: &str, name: &str) -> Result<(), String> {
        let (path, shown) = (dir.join(name), format!("{at}{name}"));
        if self.found.iter().any(|file| file.path == shown) {
            return Ok(());
        }
        let unreadable = |e: std::io::Error| format!("{} cannot be read: {e}", quoted(&shown));
        match std::fs::symlink_metadata(&path) {
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(()),
            Err(e) if e.kind() == std::io::ErrorKind::NotADirectory => return Ok(()),
            Err(e) => return Err(unreadable(e)),
            Ok(_) => {}
        }
        let meta = std::fs::metadata(&path).map_err(unreadable)?;
        if !meta.is_file() {
            return Err(format!("{} is not a regular file", quoted(&shown)));
        }
        if meta.len() > self.left || self.found.len() >= FILES_MAX {
            return Err(format!(
                "the files the CLI loads from the project are more than {FILES_MAX} or bigger than {BYTES_MAX} bytes together"
            ));
        }
        let bytes = std::fs::read(&path).map_err(unreadable)?;
        self.left = self.left.saturating_sub(bytes.len() as u64);
        self.found.push(ProjectFile {
            sha256: hash(&bytes),
            path: shown,
            name: name.to_owned(),
            bytes,
        });
        Ok(())
    }

    fn folder(&mut self, dir: &Path, at: &str, name: &str, depth: usize) -> Result<(), String> {
        let path = dir.join(name);
        if !path.is_dir() {
            return self.file(dir, at, name);
        }
        let shown = format!("{at}{name}");
        if depth > DEPTH_MAX {
            return Err(format!("{} is nested too deep", quoted(&shown)));
        }
        let entries = std::fs::read_dir(&path)
            .and_then(|all| all.collect::<Result<Vec<_>, _>>())
            .map_err(|e| format!("{} cannot be read: {e}", quoted(&shown)))?;
        let mut names: Vec<_> = entries.into_iter().map(|e| e.file_name()).collect();
        names.sort();
        for below in names {
            let below = below
                .to_str()
                .ok_or_else(|| format!("{} has a file whose name is not UTF-8", quoted(&shown)))?;
            self.folder(dir, at, &format!("{name}/{below}"), depth + 1)?;
        }
        Ok(())
    }

    fn level(&mut self, dir: &Path, at: &str) -> Result<(), String> {
        for name in SETTINGS.iter().chain(&TOP).chain(&[".claude/CLAUDE.md"]) {
            self.file(dir, at, name)?;
        }
        for name in FOLDERS {
            if std::fs::symlink_metadata(dir.join(name)).is_ok() {
                self.folder(dir, at, name, 0)?;
            }
        }
        Ok(())
    }

    fn below(&mut self, project: &Path) -> Result<(), String> {
        use std::io::ErrorKind::{NotFound, PermissionDenied};
        let mut open = vec![PathBuf::new()];
        while let Some(at) = open.pop() {
            let dir = project.join(&at);
            let shown = at.to_string_lossy();
            let bad = |e: std::io::Error| format!("{} cannot be read: {e}", quoted(&shown));
            let named = || {
                let name = at.to_str();
                name.ok_or_else(|| format!("{} has a name that is not UTF-8", quoted(&shown)))
            };
            let (mut folders, mut loads) = (Vec::new(), false);
            match std::fs::read_dir(&dir) {
                Err(e) if e.kind() == NotFound => {}
                Err(e) if e.kind() == PermissionDenied => {
                    let inside = std::fs::symlink_metadata(dir.join(".claude"));
                    loads = inside.err().is_none_or(|e| e.kind() != PermissionDenied);
                    if loads {
                        self.found.push(ProjectFile {
                            path: match named()? {
                                "" => "./".to_owned(),
                                name => format!("{name}/"),
                            },
                            name: String::new(),
                            sha256: hash(&[]),
                            bytes: Vec::new(),
                        });
                    }
                }
                Err(e) => return Err(bad(e)),
                Ok(entries) => {
                    for entry in entries {
                        let entry = entry.map_err(bad)?;
                        self.entries = self.entries.checked_sub(1).ok_or_else(|| {
                            format!(
                                "there are more than {} files and folders in it, too many to look for what the CLI loads from the folders below: raise limits.max_project_entries in your own config.toml, the settings.toml of a project cannot",
                                self.most
                            )
                        })?;
                        let name = entry.file_name();
                        loads |= TOP
                            .iter()
                            .chain(&[".claude"])
                            .any(|known| name.eq_ignore_ascii_case(known));
                        let below = at.join(&name);
                        if name != ".git"
                            && entry.file_type().is_ok_and(|kind| kind.is_dir())
                            && !FOLDERS.iter().any(|folder| below.ends_with(folder))
                        {
                            folders.push(below);
                        }
                    }
                }
            }
            if loads && at != Path::new("") {
                self.level(&dir, &format!("{}/", named()?))?;
            }
            folders.sort_by(|a, b| b.cmp(a));
            open.append(&mut folders);
        }
        Ok(())
    }

    fn main_checkout(&mut self, root: &Path) -> Result<(), String> {
        let link = root.join(".git");
        if !link.is_file() {
            return Ok(());
        }
        let text = std::fs::read_to_string(&link)
            .map_err(|e| format!("{} cannot be read: {e}", quoted(&link.to_string_lossy())))?;
        let Some(git) = text.trim_end().strip_prefix("gitdir: ") else {
            return Ok(());
        };
        let git = root.join(git);
        let shared = std::fs::read_to_string(git.join("commondir")).ok();
        let common = match &shared {
            Some(to) => git.join(to.trim_end()),
            None => match git.parent().filter(|up| up.ends_with("worktrees")) {
                Some(worktrees) => worktrees.join(".."),
                None => return Ok(()),
            },
        };
        let Some(main) = common
            .canonicalize()
            .ok()
            .filter(|common| common.ends_with(".git"))
            .and_then(|common| Some(common.parent()?.to_owned()))
        else {
            return Ok(());
        };
        let at = main
            .to_str()
            .map(|main| format!("{main}/"))
            .ok_or("the path of the main checkout is not UTF-8")?;
        self.file(&main, &at, SETTINGS[1])?;
        for name in FROM_MAIN {
            if !root.join(name).is_dir() && std::fs::symlink_metadata(main.join(name)).is_ok() {
                self.folder(&main, &at, name, 0)?;
            }
        }
        Ok(())
    }
}

pub fn project_files(project: &Path, entries: usize) -> Result<Vec<ProjectFile>, String> {
    let repo = project
        .ancestors()
        .position(|dir| dir.join(".git").exists());
    let mut reader = Reader {
        found: Vec::new(),
        left: BYTES_MAX,
        entries,
        most: entries,
    };
    let levels = project.ancestors().take(repo.unwrap_or(0) + 1);
    for (up, dir) in levels.enumerate() {
        reader.level(dir, &"../".repeat(up))?;
    }
    if let Some(root) = repo.and_then(|up| project.ancestors().nth(up)) {
        reader.main_checkout(root)?;
    }
    reader.below(project)?;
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
    pub other_files: usize,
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

fn known(value: &Value, does: &[&str], quiet: &[&str]) -> Option<String> {
    let all = value.as_object()?;
    let mut found = does.iter().filter_map(|key| all.get(*key)?.as_str());
    let does_this = found.next().filter(|_| found.next().is_none())?;
    let fits = |(key, value): (&String, &Value)| match key.as_str() {
        "args" => value.is_array(),
        key => does.contains(&key) || quiet.contains(&key) && !value.is_object(),
    };
    let more = all.get("args").map(plain).unwrap_or_default();
    all.iter()
        .all(fits)
        .then(|| format!("{does_this} {more}").trim_end().to_owned())
}

fn hooks(value: &Value) -> Vec<(ActKind, String)> {
    let Some(events) = value.as_object() else {
        return vec![(ActKind::Hook, format!("hooks: {}", plain(value)))];
    };
    const DOES: [&str; 3] = ["command", "url", "prompt"];
    const QUIET: [&str; 7] = [
        "type",
        "timeout",
        "statusMessage",
        "once",
        "async",
        "asyncRewake",
        "if",
    ];
    let mut out = Vec::new();
    for (event, groups) in events {
        let mut say = |text: String| out.push((ActKind::Hook, format!("{event}: {text}")));
        let Some(groups) = groups.as_array().filter(|groups| !groups.is_empty()) else {
            say(plain(groups));
            continue;
        };
        for group in groups {
            let handlers = group["hooks"].as_array().filter(|all| !all.is_empty());
            let usual = group.as_object().is_some_and(|keys| {
                keys.iter()
                    .all(|(key, value)| key == "hooks" || key == "matcher" && value.is_string())
            });
            match handlers.filter(|_| usual) {
                Some(handlers) => {
                    for handler in handlers {
                        say(known(handler, &DOES, &QUIET).unwrap_or_else(|| plain(handler)));
                    }
                }
                None => say(plain(group)),
            }
        }
    }
    out
}

fn servers(value: &Value) -> Vec<(ActKind, String)> {
    let named: Vec<(&str, &Value)> = match value {
        Value::Object(all) if !all.is_empty() => all
            .iter()
            .map(|(name, server)| (name.as_str(), server))
            .collect(),
        Value::Array(all) if !all.is_empty() => all
            .iter()
            .flat_map(|one| match one.as_object().filter(|one| !one.is_empty()) {
                Some(one) => one
                    .iter()
                    .map(|(name, server)| (name.as_str(), server))
                    .collect(),
                None => vec![("", one)],
            })
            .collect(),
        other => vec![("", other)],
    };
    let shown = named.into_iter().map(|(name, server)| {
        let runs = known(server, &["command", "url"], &["type"]);
        let runs = runs.unwrap_or_else(|| plain(server));
        let text = if name.is_empty() {
            format!("MCP server {runs}")
        } else {
            format!("MCP server {name}: {runs}")
        };
        (ActKind::Hook, text)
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
    match key {
        "hooks" => hooks(value),
        "mcpServers" => servers(value),
        "permissions" => permissions(value),
        "allowed-tools" | "tools" | "permissionMode" => {
            vec![(ActKind::Rule, format!("{key}: {}", plain(value)))]
        }
        key => vec![(ActKind::Setting, format!("{key}: {}", plain(value)))],
    }
}

fn frontmatter(text: &str) -> Vec<(ActKind, String)> {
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
                        let said = read
                            .iter()
                            .filter(|(key, _)| !SAY_NOTHING.contains(&key.as_str()));
                        said.flat_map(|(key, value)| powers(key, value)).collect()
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
    let mut fences = text;
    while let Some(at) = fences.find("```!") {
        fences = &fences[at + 4..];
        let mut end = 0;
        for (n, line) in fences.split_inclusive('\n').enumerate() {
            if n > 0 && line.trim_start().starts_with("```") {
                break;
            }
            end += line.len();
        }
        out.push((ActKind::Hook, format!("runs {}", fences[..end].trim())));
        fences = fences.find("```").map_or("", |close| &fences[close..]);
        if !fences.starts_with("```!") {
            fences = fences.strip_prefix("```").unwrap_or_default();
        }
    }
    for line in text.lines() {
        let runs = line.split("!`").skip(1);
        let commands = runs.filter_map(|rest| rest.split('`').next());
        out.extend(commands.map(|c| (ActKind::Hook, format!("runs {c}"))));
    }
    out
}

pub fn acts(files: &[ProjectFile], most: usize) -> Acts {
    let mut out = Acts::default();
    for file in files {
        let name = file.name.as_str();
        let ends = |tail: &str| name.to_ascii_lowercase().ends_with(tail);
        let is_settings = SETTINGS.contains(&name);
        let in_folder = name.starts_with(".claude/") && !is_settings;
        let text = String::from_utf8_lossy(&file.bytes);
        let mut found = Vec::new();
        if name.is_empty() {
            let text = "it cannot be listed, so this approval does not cover what its folders hold";
            found.push((ActKind::Setting, text.to_owned()));
        } else if is_settings || name == ".mcp.json" || in_folder && ends(".json") {
            const CONFIG: [&str; 7] = [
                ".mcp.json",
                ".lsp.json",
                "plugin.json",
                "marketplace.json",
                "hooks.json",
                "monitors.json",
                "settings.json",
            ];
            const ABOUT: [&str; 9] = [
                "name",
                "displayName",
                "version",
                "description",
                "author",
                "homepage",
                "repository",
                "license",
                "keywords",
            ];
            let last = name.rsplit('/').next().unwrap_or(name);
            let is_config = is_settings || CONFIG.iter().any(|c| last.eq_ignore_ascii_case(c));
            match serde_json::from_str::<Value>(&text) {
                Ok(Value::Object(keys))
                    if last.eq_ignore_ascii_case(".mcp.json")
                        && !keys.contains_key("mcpServers")
                        && !keys.is_empty() =>
                {
                    found.extend(servers(&Value::Object(keys)));
                }
                Ok(Value::Object(keys)) => {
                    for (key, value) in &keys {
                        let wanted = matches!(
                            key.as_str(),
                            "hooks" | "permissions" | "mcpServers" | "lspServers"
                        );
                        if wanted || is_config && (is_settings || !ABOUT.contains(&key.as_str())) {
                            found.extend(powers(key, value));
                        }
                    }
                }
                Ok(other) if is_config => {
                    found.push((ActKind::Hook, format!("{last}: {}", plain(&other))));
                }
                Ok(_) => {}
                Err(_) => {
                    out.detail.push_str(&format!(
                        "{} is not JSON, as it is:\n{}",
                        quoted(&file.path),
                        boxed(&text, most)
                    ));
                    found.push((ActKind::Hook, format!("unreadable: {text}")));
                }
            }
            if is_config || !found.is_empty() {
                out.settings_files += 1;
            } else {
                out.other_files += 1;
            }
        } else if in_folder && ends(".md") {
            out.text_files += 1;
            found = frontmatter(&text);
            found.extend(shell_in(&text));
        } else {
            out.other_files += 1;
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn issue_800_a_project_too_big_to_look_through_is_refused_and_never_cut() {
        let dir = tempfile::tempdir().unwrap();
        for name in ["a", "b", "c"] {
            std::fs::create_dir(dir.path().join(name)).unwrap();
        }
        let looked = |entries: usize| {
            let mut reader = Reader {
                found: Vec::new(),
                left: BYTES_MAX,
                entries,
                most: entries,
            };
            reader.below(dir.path())
        };
        assert_eq!(looked(3), Ok(()));
        let why = looked(2).unwrap_err();
        assert!(why.contains("more than 2 files and folders"), "{why}");
        assert!(why.contains("limits.max_project_entries"), "{why}");
    }
}
