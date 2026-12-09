//! #473 (J4): the commands that change things, one MCP tool each, each behind its own
//! `--allow` capability. Called directly on the server with a stand-in for the `busfactory`
//! binary, so what the child was given can be read back.

mod common;

use std::time::Instant;

use busfactory_core::Redactor;
use busfactory_mcp::{Caps, Server};
use serde_json::{json, Value};

const KEY: &str = "sk-ant-api03-Zq8wLm2Xv5Rt7Yb1Nc4Hd6Gf9Jk3P";

/// Every tool with the capability that alone switches it on.
const TOOLS: [(&str, &str); 17] = [
    ("workflow_pack", "workflow-pack"),
    ("workflow_install", "workflow-install"),
    ("workflow_diff", "workflow-diff"),
    ("workflow_manifest", "workflow-manifest"),
    ("workflow_export", "workflow-export"),
    ("agent_new", "agent-new"),
    ("agent_import", "agent-import"),
    ("config_init", "config-init"),
    ("project_init", "project-init"),
    ("handoff_create", "handoff-create"),
    ("ledger_new", "ledger-new"),
    ("ledger_update", "ledger-update"),
    ("memory_add", "memory-add"),
    ("memory_index", "memory-index"),
    ("skill_import", "skill-import"),
    ("session_prune", "session-prune"),
    ("extensions_test", "extensions-test"),
];

fn names(server: &Server) -> Vec<String> {
    server
        .tools()
        .into_iter()
        .map(|t| t.name.to_string())
        .collect()
}

/// A server whose child is a script that records its arguments, its stdin and how many
/// BUSFACTORY_I_KNOW variables reached it. An `exit` file in the directory is the status it ends with.
fn fake(caps: Caps) -> (Server, busfactory_testkit::Xdg, std::path::PathBuf) {
    use std::os::unix::fs::PermissionsExt;
    let (server, home) = common::server(caps, Redactor::new());
    let dir = home.path().join("fake");
    std::fs::create_dir_all(&dir).unwrap();
    let script = format!(
        "#!/bin/sh\nprintf '%s\\n' \"$@\" > '{d}/argv.txt'\ncat > '{d}/stdin.txt'\nenv | grep -c '^BUSFACTORY_I_KNOW=' > '{d}/know.txt'\necho out-line\n[ -e '{d}/exit' ] && {{ echo \"bad key {head}\"\"{tail}\" >&2; exit \"$(cat '{d}/exit')\"; }}\nexit 0\n",
        d = dir.display(),
        // Split in the file, whole on stderr, so the key is never on disk but the child can print it.
        head = &KEY[..16],
        tail = &KEY[16..],
    );
    let program = dir.join("busfactory");
    std::fs::write(&program, script).unwrap();
    std::fs::set_permissions(&program, std::fs::Permissions::from_mode(0o755)).unwrap();
    (server.with_commands(program), home, dir)
}

fn call(
    server: &Server,
    tool: &str,
    args: Value,
) -> Result<rmcp::model::CallToolResult, rmcp::ErrorData> {
    server.call(None, tool, args.as_object().cloned(), Instant::now())
}

fn argv(dir: &std::path::Path) -> Vec<String> {
    std::fs::read_to_string(dir.join("argv.txt"))
        .unwrap()
        .lines()
        .map(str::to_owned)
        .collect()
}

#[test]
fn j473_flags_off_none_of_them_is_listed_or_reachable() {
    let (server, _home) = common::server(Caps::default(), Redactor::new());
    let listed = names(&server);
    for (tool, _) in TOOLS {
        assert!(
            !listed.iter().any(|n| n == tool),
            "{tool} is listed with no flags"
        );
        let err = call(&server, tool, json!({})).expect_err(tool);
        assert_eq!(err.code.0, -32602, "{tool}");
    }
}

#[test]
fn j473_a_capability_for_one_tool_adds_that_tool_and_no_other() {
    for (tool, cap) in TOOLS {
        let mut caps = Caps::default();
        caps.allow(cap)
            .unwrap_or_else(|e| panic!("--allow {cap}: {e}"));
        let (server, _home) = common::server(caps, Redactor::new());
        let listed = names(&server);
        let on: Vec<_> = TOOLS
            .iter()
            .filter(|(t, _)| listed.iter().any(|n| n == t))
            .map(|(t, _)| *t)
            .collect();
        assert_eq!(on, [tool], "--allow {cap}");
    }
}

#[test]
fn j473_write_and_run_do_not_switch_any_of_them_on() {
    let mut caps = Caps::default();
    for cap in ["write", "gates", "run"] {
        caps.allow(cap).unwrap();
    }
    let (server, _home) = common::server(caps, Redactor::new());
    let listed = names(&server);
    assert!(
        TOOLS.iter().all(|(t, _)| !listed.iter().any(|n| n == t)),
        "{listed:?}"
    );
}

#[test]
fn j473_every_tool_says_whether_it_changes_things() {
    for (tool, cap) in TOOLS {
        let mut caps = Caps::default();
        caps.allow(cap).unwrap();
        let (server, _home) = common::server(caps, Redactor::new());
        let t = server
            .tools()
            .into_iter()
            .find(|t| t.name == tool)
            .expect(tool);
        let a = t.annotations.expect("annotations");
        // A diff only reads; every other one writes.
        assert_eq!(a.read_only_hint, Some(tool == "workflow_diff"), "{tool}");
        assert_eq!(a.open_world_hint, Some(false), "{tool}");
    }
}

#[test]
fn j473_destructive_hint_is_true_for_every_tool_that_deletes_overwrites_or_forces() {
    // The tools whose command deletes, prunes, overwrites, or takes a force or apply flag.
    let destructive = [
        "workflow_pack",
        "workflow_install",
        "workflow_export",
        "ledger_update",
        "memory_index",
        "session_prune",
    ];
    for (tool, cap) in TOOLS {
        let mut caps = Caps::default();
        caps.allow(cap).unwrap();
        let (server, _home) = common::server(caps, Redactor::new());
        let t = server
            .tools()
            .into_iter()
            .find(|t| t.name == tool)
            .expect(tool);
        let hint = t.annotations.expect("annotations").destructive_hint;
        assert_eq!(hint, Some(destructive.contains(&tool)), "{tool}");
    }
}

#[test]
fn j473_the_child_gets_the_command_and_its_arguments_after_a_double_dash() {
    let mut caps = Caps::default();
    for cap in [
        "workflow-pack",
        "agent-new",
        "memory-add",
        "workflow-manifest",
    ] {
        caps.allow(cap).unwrap();
    }
    let (server, home, dir) = fake(caps);
    let cwd = home.path().join("proj").display().to_string();

    let r = call(&server, "agent_new", json!({ "name": "scout" })).unwrap();
    assert_ne!(r.is_error, Some(true), "{r:?}");
    assert_eq!(argv(&dir), ["--cwd", &cwd, "agent", "new", "--", "scout"]);

    call(&server, "workflow_pack", json!({ "names": ["a", "b"], "output": "out.busfactory", "description": "d", "force": true })).unwrap();
    assert_eq!(
        argv(&dir),
        [
            "--cwd",
            &cwd,
            "workflow",
            "pack",
            "--output",
            "out.busfactory",
            "--description",
            "d",
            "--force",
            "--",
            "a",
            "b"
        ]
    );

    call(
        &server,
        "memory_add",
        json!({ "text": "-rf is just text", "type": "note" }),
    )
    .unwrap();
    assert_eq!(
        argv(&dir),
        [
            "--cwd",
            &cwd,
            "memory",
            "add",
            "--type",
            "note",
            "--",
            "-rf is just text"
        ]
    );

    // The manifest's task input goes on stdin, never on the command line.
    call(
        &server,
        "workflow_manifest",
        json!({ "target": "ship", "input": "the task" }),
    )
    .unwrap();
    assert_eq!(
        argv(&dir),
        ["--cwd", &cwd, "workflow", "manifest", "--input", "-", "--", "ship"]
    );
    assert_eq!(
        std::fs::read_to_string(dir.join("stdin.txt")).unwrap(),
        "the task"
    );
}

#[test]
fn j473_the_result_is_the_childs_output_and_a_failure_is_an_error_without_a_key() {
    let mut caps = Caps::default();
    caps.allow("config-init").unwrap();
    let (server, _home, dir) = fake(caps);
    let ok = call(&server, "config_init", json!({})).unwrap();
    assert_ne!(ok.is_error, Some(true));
    let body = ok.structured_content.expect("structured");
    assert_eq!(body["exit_code"], 0);
    assert!(
        body["stdout"].as_str().unwrap().contains("out-line"),
        "{body}"
    );

    std::fs::write(dir.join("exit"), "3").unwrap();
    let bad = call(&server, "config_init", json!({})).unwrap();
    assert_eq!(bad.is_error, Some(true));
    let text = format!("{bad:?}");
    assert!(text.contains("exit 3"), "{text}");
    assert!(
        !text.contains("sk-ant-api03-Zq8w"),
        "the child's stderr was not redacted: {text}"
    );
}

#[test]
fn j473_the_child_never_sees_the_override_variable() {
    std::env::set_var("BUSFACTORY_I_KNOW", "1");
    let mut caps = Caps::default();
    caps.allow("project-init").unwrap();
    let (server, _home, dir) = fake(caps);
    call(&server, "project_init", json!({})).unwrap();
    assert_eq!(
        std::fs::read_to_string(dir.join("know.txt"))
            .unwrap()
            .trim(),
        "0"
    );
}

#[test]
fn j473_a_secret_in_an_argument_is_refused_and_nothing_is_started() {
    let mut caps = Caps::default();
    caps.allow("ledger-update").unwrap();
    let (server, _home, dir) = fake(caps);
    let r = call(
        &server,
        "ledger_update",
        json!({ "section": "Notes", "text": format!("token {KEY}") }),
    )
    .unwrap();
    assert_eq!(r.is_error, Some(true));
    assert!(
        !format!("{r:?}").contains("Zq8wLm2Xv5"),
        "the key was echoed"
    );
    assert!(
        !dir.join("argv.txt").exists(),
        "a child was started with a key on its command line"
    );
}

#[test]
fn j473_paths_stay_inside_the_project() {
    let mut caps = Caps::default();
    caps.allow("workflow-pack").unwrap();
    caps.allow("workflow-install").unwrap();
    let (server, _home, dir) = fake(caps);
    for bad in ["../out.busfactory", "/etc/out.busfactory", "a/../../b", ""] {
        let r = call(
            &server,
            "workflow_pack",
            json!({ "names": ["a"], "output": bad }),
        )
        .unwrap();
        assert_eq!(r.is_error, Some(true), "{bad:?}");
        let r = call(&server, "workflow_install", json!({ "file": bad })).unwrap();
        assert_eq!(r.is_error, Some(true), "{bad:?}");
    }
    assert!(!dir.join("argv.txt").exists());
}

#[test]
fn j473_arguments_the_schema_forbids_are_invalid_params() {
    let mut caps = Caps::default();
    caps.allow("agent-new").unwrap();
    let (server, _home, _dir) = fake(caps);
    for args in [
        json!({}),
        json!({ "name": "x", "extra": 1 }),
        json!({ "name": 3 }),
    ] {
        let err = call(&server, "agent_new", args.clone()).expect_err(&args.to_string());
        assert_eq!(err.code.0, -32602);
    }
}

#[test]
fn j473_an_install_never_trusts_gates() {
    let mut caps = Caps::default();
    caps.allow("workflow-install").unwrap();
    let (server, home, dir) = fake(caps);
    let cwd = home.path().join("proj").display().to_string();
    call(
        &server,
        "workflow_install",
        json!({ "file": "x.busfactory", "user": true, "force": true }),
    )
    .unwrap();
    let got = argv(&dir);
    assert_eq!(
        got,
        [
            "--cwd",
            &cwd,
            "workflow",
            "install",
            "--user",
            "--force",
            "--",
            "x.busfactory"
        ]
    );
    let err = call(
        &server,
        "workflow_install",
        json!({ "file": "x.busfactory", "allow": ["gates"] }),
    )
    .expect_err("allow");
    assert_eq!(err.code.0, -32602);
}

#[test]
fn j473_the_audit_line_is_tagged_mcp_and_a_retype_confirm_is_asked() {
    let mut caps = Caps::default();
    caps.allow("agent-new").unwrap();
    caps.allow("project-init").unwrap();
    let (server, home, _dir) = fake(caps);
    call(&server, "agent_new", json!({ "name": "scout" })).unwrap();
    let lines = common::audit_lines(&home);
    let line = lines
        .iter()
        .find(|l| l["tool"] == "agent_new")
        .expect("an audit line");
    assert_eq!(line["via"], "mcp");
    assert_eq!(line["ok"], true);

    // The user retypes the name; a command with no name retypes the tool's own name.
    assert!(
        server
            .confirmation_form("agent_new", &json!({ "name": "scout" }))
            .is_some(),
        "no form for agent_new"
    );
    assert!(
        server
            .confirmation_form("project_init", &json!({}))
            .is_some(),
        "no form for project_init"
    );
    let typed = |t: &str| {
        rmcp::model::ElicitResult::new(rmcp::model::ElicitationAction::Accept)
            .with_content(json!({ "name": t }))
    };
    assert!(server
        .confirmation_check("agent_new", &json!({ "name": "scout" }), &typed("other"))
        .is_err());
    assert!(server
        .confirmation_check("agent_new", &json!({ "name": "scout" }), &typed("scout"))
        .is_ok());
    assert!(server
        .confirmation_check("project_init", &json!({}), &typed("project_init"))
        .is_ok());
}

#[test]
fn j473_a_server_without_a_program_refuses_the_call() {
    let mut caps = Caps::default();
    caps.allow("agent-new").unwrap();
    let (server, _home) = common::server(caps, Redactor::new());
    let r = call(&server, "agent_new", json!({ "name": "x" })).unwrap();
    assert_eq!(r.is_error, Some(true));
}
