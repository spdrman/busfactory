use std::path::{Path, PathBuf};

fn sources(dir: &Path, found: &mut Vec<PathBuf>) {
    for entry in std::fs::read_dir(dir).unwrap().flatten() {
        let path = entry.path();
        if path.is_dir() {
            sources(&path, found);
        } else if path.extension().is_some_and(|e| e == "rs") {
            found.push(path);
        }
    }
}

#[test]
fn no_child_process_started_by_a_tool_or_a_json_command_inherits_stdout_or_stdin_818() {
    let crates = Path::new(env!("CARGO_MANIFEST_DIR")).join("..");
    let mut files = Vec::new();
    for name in [
        "busfactory-depot",
        "busfactory-mcp",
        "busfactory-depot-core",
    ] {
        sources(&crates.join(name).join("src"), &mut files);
    }
    assert!(files.len() > 50, "{} files", files.len());
    let mut inherits = Vec::new();
    for file in files {
        let text = std::fs::read_to_string(&file).unwrap();
        let text = text.split("#[cfg(test)]").next().unwrap();
        for call in [".status()", ".spawn()"] {
            for (at, _) in text.match_indices(call) {
                let before = &text[at.saturating_sub(700)..at];
                let Some(start) = before.rfind("Command::new") else {
                    continue;
                };
                let builder = &before[start..];
                if !(builder.contains(".stdout(") && builder.contains(".stdin(")) {
                    let line = text[..at].matches('\n').count() + 1;
                    inherits.push(format!("{}:{line} {call}", file.display()));
                }
            }
        }
    }
    assert!(
        inherits.is_empty(),
        "a child started here inherits stdout or stdin; use .output() or set both: {inherits:#?}"
    );
}
