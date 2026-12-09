//! #311: an artifact is shown or opened by Rust, from inside its run, and only what is safe opens.

use std::fs;
use std::os::unix::fs::{symlink, PermissionsExt};
use std::path::Path;
use std::time::{Duration, SystemTime};

use busfactory_desktop_lib::artifacts::{plan, Action};
use busfactory_desktop_lib::host::{Host, Source};
use busfactory_trace::{AttemptRef, EventIds, EventKind, Origin, TraceEvent, Visibility};
use serde_json::json;

fn run_dir() -> (tempfile::TempDir, std::path::PathBuf) {
    let root = tempfile::tempdir().unwrap();
    let dir = root.path().join("runs/run-a");
    fs::create_dir_all(dir.join("objects")).unwrap();
    fs::write(root.path().join("outside.txt"), "not yours").unwrap();
    (root, dir)
}

fn put(dir: &Path, name: &str, bytes: &[u8]) {
    fs::write(dir.join(name), bytes).unwrap();
}

fn open(dir: &Path, name: &str) -> Result<(), String> {
    plan(dir, Some(name), None, Action::Open, true).map(|_| ())
}

#[test]
fn nothing_outside_the_run_is_shown_or_opened_311() {
    let (root, dir) = run_dir();
    symlink(root.path().join("outside.txt"), dir.join("link.txt")).unwrap();
    symlink(root.path(), dir.join("up")).unwrap();
    let outside = root.path().join("outside.txt");
    for name in [
        "../../outside.txt",
        outside.to_str().unwrap(),
        "link.txt",
        "up/outside.txt",
        "objects",
        "missing.txt",
        "",
    ] {
        for action in [Action::Reveal, Action::Open] {
            let got = plan(&dir, Some(name), None, action, true);
            assert!(got.is_err(), "{name:?} {action:?}: {got:?}");
        }
    }
    assert!(plan(
        &dir,
        None,
        Some("file:///etc/passwd"),
        Action::Reveal,
        false
    )
    .is_err());
    assert!(plan(
        &dir,
        None,
        Some("local://objects/../x.json"),
        Action::Reveal,
        false
    )
    .is_err());
}

#[test]
fn only_text_images_and_pdf_open_and_never_anything_that_runs_311() {
    let (_root, dir) = run_dir();
    put(&dir, "notes.md", b"# fine\n");
    put(&dir, "shot.png", b"\x89PNG\r\n\x1a\n....");
    put(&dir, "doc.pdf", b"%PDF-1.7\n");
    for good in ["notes.md", "shot.png", "doc.pdf"] {
        open(&dir, good).unwrap();
    }
    put(&dir, "run.sh", b"echo hi\n");
    put(&dir, "script.txt", b"#!/bin/sh\n");
    put(&dir, "binary.txt", b"\x7fELF\0\0");
    put(&dir, "fake.png", b"MZ\x90\0");
    put(&dir, "page.html", b"<script></script>");
    put(&dir, "drawing.svg", b"<svg/>");
    put(&dir, "App.desktop", b"[Desktop Entry]\n");
    put(&dir, "plain", b"no extension\n");
    put(&dir, "exec.txt", b"text\n");
    fs::set_permissions(dir.join("exec.txt"), fs::Permissions::from_mode(0o755)).unwrap();
    for bad in [
        "run.sh",
        "script.txt",
        "binary.txt",
        "fake.png",
        "page.html",
        "drawing.svg",
        "App.desktop",
        "plain",
        "exec.txt",
    ] {
        assert!(open(&dir, bad).is_err(), "{bad} opened");
        // Revealing is still allowed: it runs nothing.
        plan(&dir, Some(bad), None, Action::Reveal, false).unwrap();
    }
}

#[test]
fn opening_needs_a_yes_and_the_webview_only_names_an_event_311() {
    let (root, dir) = run_dir();
    put(&dir, "report.md", b"done\n");
    let attempt = AttemptRef {
        workflow_run_id: Default::default(),
        attempt_id: Default::default(),
        parent_attempt_id: None,
        provider_extension: "claude-code".into(),
    };
    let mut ids = EventIds::default();
    let mut event = |kind: EventKind, name: &str| {
        let at = SystemTime::UNIX_EPOCH + Duration::from_secs(1_800_000_000);
        let mut e = TraceEvent::new(
            &attempt,
            ids.next(at, &[name.as_bytes()]),
            kind,
            Origin::CliStream,
            Visibility::Observed,
            at,
            "artifacts-311/1",
        );
        e.data = json!({ "name": name });
        e
    };
    let events = [
        event(EventKind::ArtifactCreated, "report.md"),
        event(EventKind::MessageChunk, "report.md"),
    ];
    let lines: String = events
        .iter()
        .map(|e| serde_json::to_string(e).unwrap() + "\n")
        .collect();
    put(&dir, "events.jsonl", lines.as_bytes());

    let host = Host::new(root.path().join("runs"), root.path().join("fixture"));
    let id = events[0].event_id.to_string();
    let ask = |event: &str, action, confirmed| {
        host.artifact(Source::Runs, "run-a", event, action, confirmed)
    };
    assert!(ask(&id, Action::Open, false)
        .unwrap_err()
        .contains("needs a yes"));
    let (program, args) = ask(&id, Action::Open, true).unwrap();
    assert!(program == "xdg-open" || program == "open");
    let want = fs::canonicalize(dir.join("report.md")).unwrap();
    assert_eq!(args, [want.into_os_string()]);
    ask(&id, Action::Reveal, false).unwrap();
    // Not an artifact event, not an event, and not a path.
    assert!(ask(&events[1].event_id.to_string(), Action::Reveal, false).is_err());
    assert!(ask("report.md", Action::Reveal, false).is_err());
}
