//! #799 part 4, on the server called directly: the table rows, the capabilities, what a secret
//! does, and the size cap of the read tools.

mod common;

use std::fs;
use std::time::Instant;

use busfactory_core::mcp_caps::{client_can, ALL};
use busfactory_core::mcp_tools::{by_name, Confirmation, Needs, TABLE};
use busfactory_core::persist::session::SessionMeta;
use busfactory_core::persist::transcript::RunMeta;
use busfactory_core::{AccountName, Redactor};
use busfactory_mcp::{Caps, Server};
use rmcp::model::CallToolResult;
use serde_json::{json, Value};

const KEY: &str = "live-credential-4d5e6f7a8b";
const SESSION: &str = "01J9ZQ8X3K5M7N2P4R6T8V0W2Y";

const READ: [&str; 9] = [
    "recorded_runs_replay",
    "recorded_runs_compare",
    "recorded_runs_repro",
    "recorded_runs_rerun",
    "saved_session_log",
    "saved_session_replay",
    "saved_session_resume",
    "driver_validate",
    "skill_validate",
];

const GATED: [(&str, &str); 2] = [
    ("driver_eval", "driver-eval"),
    ("config_edit", "config-edit"),
];

fn call(server: &Server, tool: &str, args: Value) -> Result<CallToolResult, rmcp::ErrorData> {
    server.call(None, tool, args.as_object().cloned(), Instant::now())
}

fn names(server: &Server) -> Vec<String> {
    server
        .tools()
        .into_iter()
        .map(|t| t.name.to_string())
        .collect()
}

#[test]
fn every_read_tool_has_an_always_row_and_every_gated_one_a_row_with_its_capability() {
    for name in READ {
        let row = by_name(name).unwrap_or_else(|| panic!("{name} has no row"));
        assert_eq!(row.needs, Needs::Always, "{name}");
        assert_eq!(row.confirmation, Confirmation::None, "{name}");
    }
    for (name, cap) in GATED {
        let row = by_name(name).unwrap_or_else(|| panic!("{name} has no row"));
        assert_eq!(row.needs, Needs::Cap(cap), "{name}");
        assert_eq!(row.confirmation, Confirmation::Retype, "{name}");
        assert!(ALL.contains(&cap), "{cap} is not in mcp_caps::ALL");
        assert!(!client_can(cap), "{cap} is the keyboard's");
    }
    assert!(TABLE.iter().filter(|r| READ.contains(&r.name)).count() == READ.len());
    let export = by_name("saved_session_export").unwrap();
    assert_eq!(export.needs, Needs::Cap("session-transcript"));
    assert_eq!(export.confirmation, Confirmation::None);
    assert!(ALL.contains(&"session-transcript"));
}

#[test]
fn a_gated_tool_is_listed_only_with_its_capability() {
    let (server, _home) = common::server(Caps::default(), Redactor::new());
    let listed = names(&server);
    for (name, _) in GATED {
        assert!(!listed.contains(&name.to_owned()), "{name}");
        assert_eq!(
            call(&server, name, json!({})).unwrap_err().code.0,
            -32602,
            "{name}"
        );
    }
    for (name, cap) in GATED {
        let mut caps = Caps::default();
        caps.allow(cap).unwrap();
        let (server, _home) = common::server(caps, Redactor::new());
        let listed = names(&server);
        assert!(listed.contains(&name.to_owned()), "{name} with {cap}");
        for (other, _) in GATED.iter().filter(|(n, _)| *n != name) {
            assert!(
                !listed.contains(&(*other).to_owned()),
                "{other} came with {cap}"
            );
        }
    }
}

#[test]
fn a_secret_in_an_edit_is_refused_and_is_in_neither_the_result_nor_the_audit() {
    let redactor = Redactor::new();
    redactor.register(&AccountName("planted".into()), KEY);
    let mut caps = Caps::default();
    caps.allow("config-edit").unwrap();
    let (server, home) = common::server(caps, redactor);
    let file = home.paths.config_file();
    fs::create_dir_all(file.parent().unwrap()).unwrap();
    fs::write(&file, "[ui]\ntheme = \"recording\"\n").unwrap();
    let before = fs::read(&file).unwrap();
    let r = call(
        &server,
        "config_edit",
        json!({ "key": "ui.theme", "value": KEY }),
    )
    .unwrap();
    assert_eq!(r.is_error, Some(true));
    assert!(!serde_json::to_string(&r).unwrap().contains(KEY));
    assert_eq!(before, fs::read(&file).unwrap());
    for line in common::audit_lines(&home) {
        assert!(!line.to_string().contains(KEY), "{line}");
    }
}

#[test]
fn the_export_is_hidden_and_refused_without_the_transcript_capability() {
    let (server, home) = common::server(Caps::default(), Redactor::new());
    assert!(!names(&server).contains(&"saved_session_export".to_string()));
    assert!(call(&server, "saved_session_export", json!({ "id": SESSION })).is_err());
    assert!(!home
        .paths
        .state
        .join("sessions")
        .join(SESSION)
        .join("export")
        .exists());
    let mut caps = Caps::default();
    caps.allow("session-transcript").unwrap();
    let (server, _home) = common::server(caps, Redactor::new());
    assert!(names(&server).contains(&"saved_session_export".to_string()));
}

#[test]
fn an_export_longer_than_the_cap_is_cut_and_says_so() {
    let mut caps = Caps::default();
    caps.allow("session-transcript").unwrap();
    let (server, home) = common::server(caps, Redactor::new());
    let dir = home.paths.state.join("sessions").join(SESSION);
    let run = dir.join("runs/R1");
    fs::create_dir_all(&run).unwrap();
    SessionMeta::new(
        SESSION.parse().unwrap(),
        "2026-12-08T10:00:00Z".into(),
        None,
        home.path().join("proj"),
        "general",
    )
    .write(&dir)
    .unwrap();
    let meta = RunMeta {
        id: "R1".into(),
        driver: "general".into(),
        ..RunMeta::default()
    };
    fs::write(run.join("meta.json"), serde_json::to_string(&meta).unwrap()).unwrap();
    let line = |n: usize| {
        json!({ "t": "t", "type": "message", "role": "user", "blocks": [{ "type": "text", "text": format!("{n} {}", "x".repeat(900)) }] })
            .to_string()
    };
    let lines: Vec<String> = (0..400).map(line).collect();
    fs::write(run.join("transcript.jsonl"), lines.join("\n")).unwrap();
    for format in ["jsonl", "md"] {
        let r = call(
            &server,
            "saved_session_export",
            json!({ "id": SESSION, "format": format }),
        )
        .unwrap();
        assert_ne!(r.is_error, Some(true), "{format}");
        let body = r.structured_content.unwrap();
        assert_eq!(body["truncated"], true, "{format}");
        assert!(
            body.to_string().len() < 160 * 1024,
            "{format}: {}",
            body.to_string().len()
        );
    }
    assert!(!dir.join("export").exists());
}
