//! Reveal or open one artifact (#311).

use std::process::{Command, Stdio};

use crate::artifacts::Action;
use crate::host::{Host, Source};

#[tauri::command(async)]
pub fn artifact_open(
    host: tauri::State<'_, Host>,
    source: Source,
    run: String,
    event_id: String,
    action: Action,
    confirmed: bool,
) -> Result<(), String> {
    let (program, args) = host.artifact(source, &run, &event_id, action, confirmed)?;
    let mut child = Command::new(program)
        .args(args)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .map_err(|e| format!("{program} did not start: {e}"))?;
    std::thread::spawn(move || child.wait());
    Ok(())
}
