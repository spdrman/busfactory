//! Showing or opening an artifact (#311). The webview names an event of a run, never a file; Rust
//! finds the file inside that run's directory and decides what may be done with it.

use std::ffi::OsString;
use std::fs;
use std::io::Read;
use std::path::{Component, Path, PathBuf};

use serde::Deserialize;

#[derive(Deserialize, Clone, Copy, Debug, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum Action {
    /// Show it in the file manager.
    Reveal,
    /// Hand it to the system's app: text, images and PDF only, after the user's yes.
    Open,
}

/// The file an `artifact_created` event means: a file of that name in the run's directory, or the
/// payload the run kept for it. Canonical, and inside the canonical run directory.
fn file(dir: &Path, name: Option<&str>, kept: Option<&str>) -> Result<PathBuf, String> {
    let root = fs::canonicalize(dir).map_err(|e| format!("the run directory is gone: {e}"))?;
    let mut candidates = Vec::new();
    if let Some(name) = name {
        let relative = Path::new(name);
        if !relative
            .components()
            .all(|c| matches!(c, Component::Normal(_)))
        {
            return Err("the artifact names a place outside the run".into());
        }
        candidates.push(root.join(relative));
    }
    if let Some(hash) = kept
        .and_then(|k| k.strip_prefix("local://objects/"))
        .and_then(|k| k.strip_suffix(".json"))
        .filter(|h| h.len() == 64 && h.bytes().all(|b| b.is_ascii_hexdigit()))
    {
        candidates.push(root.join("objects").join(format!("{hash}.json")));
    }
    for candidate in candidates {
        let Ok(found) = fs::canonicalize(&candidate) else {
            continue;
        };
        // After resolving links, so a link out of the run is refused.
        if !found.starts_with(&root) {
            return Err("the artifact points outside the run".into());
        }
        if !found.is_file() {
            return Err("the artifact is not a file".into());
        }
        return Ok(found);
    }
    Err("the run kept no file for this artifact".into())
}

/// Text, images and PDF, judged by the name the system picks an app by and by the first bytes.
fn openable(path: &Path) -> Result<(), String> {
    const REFUSED: &str =
        "only text, images and PDF are opened; reveal it and decide in the file manager";
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let mode = fs::metadata(path)
            .map_err(|e| e.to_string())?
            .permissions()
            .mode();
        if mode & 0o111 != 0 {
            return Err(format!("this file is executable: {REFUSED}"));
        }
    }
    let mut head = Vec::new();
    fs::File::open(path)
        .and_then(|f| f.take(8192).read_to_end(&mut head))
        .map_err(|e| e.to_string())?;
    let extension = path
        .extension()
        .and_then(|e| e.to_str())
        .unwrap_or_default()
        .to_ascii_lowercase();
    let fits = match extension.as_str() {
        "txt" | "log" | "md" | "json" | "csv" | "diff" | "patch" => {
            !head.starts_with(b"#!")
                && !head.contains(&0)
                // A character cut in two by the 8 KiB window is not an error.
                && std::str::from_utf8(&head).map_or_else(|e| e.error_len().is_none(), |_| true)
        }
        "png" => head.starts_with(b"\x89PNG\r\n"),
        "jpg" | "jpeg" => head.starts_with(&[0xff, 0xd8, 0xff]),
        "gif" => head.starts_with(b"GIF8"),
        "webp" => head.starts_with(b"RIFF") && head.get(8..12) == Some(b"WEBP"),
        "pdf" => head.starts_with(b"%PDF-"),
        _ => false,
    };
    fits.then_some(()).ok_or_else(|| REFUSED.into())
}

/// The program and arguments that carry out `action`, or why it will not be done. The path is
/// absolute, so no program can read it as an option.
pub fn plan(
    dir: &Path,
    name: Option<&str>,
    kept: Option<&str>,
    action: Action,
    confirmed: bool,
) -> Result<(&'static str, Vec<OsString>), String> {
    let found = file(dir, name, kept)?;
    if action == Action::Open {
        if !confirmed {
            return Err("opening needs a yes from the user".into());
        }
        openable(&found)?;
    }
    let mac = cfg!(target_os = "macos");
    let program = if mac { "open" } else { "xdg-open" };
    let args = match action {
        Action::Open => vec![found.into_os_string()],
        Action::Reveal if mac => vec!["-R".into(), found.into_os_string()],
        // No portable "select this file" on Linux: show the directory it is in.
        Action::Reveal => vec![found.parent().unwrap_or(dir).as_os_str().to_owned()],
    };
    Ok((program, args))
}
