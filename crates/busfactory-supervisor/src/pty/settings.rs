use std::io::Write;
use std::os::unix::fs::OpenOptionsExt;
use std::path::{Path, PathBuf};

use serde_json::json;

const HOOKS: [&str; 14] = [
    "SessionStart",
    "SessionEnd",
    "UserPromptSubmit",
    "PermissionRequest",
    "PermissionDenied",
    "PreToolUse",
    "PostToolUse",
    "PostToolUseFailure",
    "SubagentStart",
    "SubagentStop",
    "Notification",
    "Stop",
    "StopFailure",
    "Interrupt",
];

pub(super) fn quote(path: &Path) -> String {
    format!("'{}'", path.to_string_lossy().replace('\'', "'\\''"))
}

pub(super) fn write(dir: &Path, command: &str) -> std::io::Result<PathBuf> {
    let hook = json!([{ "hooks": [{ "type": "command", "command": command }] }]);
    let hooks: serde_json::Map<String, serde_json::Value> = HOOKS
        .into_iter()
        .map(|name| (name.to_owned(), hook.clone()))
        .collect();
    let settings = json!({
        "disableAllHooks": false,
        "editorMode": "normal",
        "autoContinueAtUsageLimit": false,
        "hooks": hooks,
        "statusLine": { "type": "command", "command": command },
    });
    let path = dir.join("settings.json");
    let mut file = std::fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(0o600)
        .open(&path)?;
    file.write_all(settings.to_string().as_bytes())?;
    Ok(path)
}
