use std::path::{Path, PathBuf};

use serde_json::Value;
use sha2::{Digest, Sha256};

use crate::shown::{boxed, quoted};

const TOP: [&str; 3] = ["CLAUDE.md", "CLAUDE.local.md", ".mcp.json"];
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

pub fn acts(files: &[ProjectFile], most: usize) -> String {
    let mut out = String::new();
    for file in files {
        let name = file.path.trim_start_matches("../");
        if !SETTINGS.contains(&name) {
            continue;
        }
        let text = String::from_utf8_lossy(&file.bytes);
        let Ok(Value::Object(settings)) = serde_json::from_str::<Value>(&text) else {
            out.push_str(&format!("{} is not JSON, as it is:\n", quoted(&file.path)));
            out.push_str(&boxed(&text, most));
            continue;
        };
        for (key, value) in &settings {
            let what = match key.as_str() {
                "hooks" => "HOOKS, commands that run as you at every start, tool or turn",
                "permissions" => {
                    "PERMISSION RULES, what is allowed here is done without a question"
                }
                _ => continue,
            };
            out.push_str(&format!("{what}, from {}:\n", quoted(&file.path)));
            out.push_str(&boxed(
                &serde_json::to_string_pretty(value).unwrap_or_default(),
                most,
            ));
        }
        let rest: serde_json::Map<String, Value> = settings
            .into_iter()
            .filter(|(k, _)| k != "hooks" && k != "permissions")
            .collect();
        if !rest.is_empty() {
            out.push_str(&format!("Other settings from {}:\n", quoted(&file.path)));
            out.push_str(&boxed(
                &serde_json::to_string_pretty(&rest).unwrap_or_default(),
                most,
            ));
        }
    }
    out
}
