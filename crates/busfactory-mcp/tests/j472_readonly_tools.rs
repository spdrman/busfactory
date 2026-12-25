//! J3 (#472): the read-only tools for the rest of the CLI, on the default surface. Each tool has a
//! typed input and output schema, and a key planted in what it shows never comes out.

mod common;

use std::fs;
use std::path::Path;
use std::time::Instant;

use busfactory_core::config::Config;
use busfactory_core::continuity::learn::{self, Learning};
use busfactory_core::continuity::transfer::{self, Front, Transfer};
use busfactory_core::continuity::{logbook, Layout};
use busfactory_core::persist::session::SessionMeta;
use busfactory_core::{AccountName, Redactor};
use busfactory_mcp::{Caps, Server};
use busfactory_testkit::Xdg;
use rmcp::model::CallToolResult;
use serde_json::{json, Value};

const KEY: &str = "live-credential-4d5e6f7a8b";
const SESSION: &str = "01J9ZQ8X3K5M7N2P4R6T8V0W2Y";

const TOOLS: [&str; 20] = [
    "driver_show",
    "driver_where",
    "driver_stats",
    "skill_list",
    "skill_show",
    "account_list",
    "saved_session_list",
    "saved_session_show",
    "transfer_list",
    "transfer_show",
    "logbook_show",
    "memory_recall",
    "recorded_runs_list",
    "recorded_runs_inspect",
    "config_path",
    "config_show",
    "config_validate",
    "timetable_print",
    "doctor",
    "version",
];

fn call(server: &Server, tool: &str, args: Value) -> CallToolResult {
    server
        .call(None, tool, args.as_object().cloned(), Instant::now())
        .unwrap()
}

fn structured(server: &Server, tool: &str, args: Value) -> Value {
    let r = call(server, tool, args);
    assert_ne!(r.is_error, Some(true), "{tool}: {r:?}");
    r.structured_content.expect("structured content")
}

/// A server whose home holds one of everything, each with a marker and the key planted in it.
fn planted() -> (Server, Xdg) {
    let redactor = Redactor::new();
    redactor.register(&AccountName("planted".into()), KEY);
    let (server, home) = common::server(Caps::default(), redactor);
    let project = home.path().join("proj");
    let at = |p: &Path, text: &str| {
        fs::create_dir_all(p.parent().unwrap()).unwrap();
        fs::write(p, text).unwrap();
    };
    at(
        &project.join(".busfactory/drivers/a.md"),
        &format!("---\nname: a\ndescription: MARK-driver {KEY}\n---\nDo.\n"),
    );
    at(
        &project.join(".busfactory/skills/deploy/SKILL.md"),
        &format!(
            "---\nname: deploy\ndescription: MARK-skill {KEY}\n---\nbody MARK-skillbody {KEY}\n"
        ),
    );
    at(
        &home.paths.config_file(),
        &format!(
            "[[account]]\nname = \"work\"\nprovider = \"fake\"\nlabel = \"MARK-account {KEY}\"\nauth = {{ env = \"WORK_KEY\" }}\n\n\
             [[timetable]]\nname = \"nightly\"\ndriver = \"general\"\nprompt = \"MARK-timetable {KEY}\"\ncron = \"0 3 * * *\"\nproject = \"/tmp/p\"\n"
        ),
    );
    let dir = home.paths.state.join("sessions").join(SESSION);
    fs::create_dir_all(&dir).unwrap();
    SessionMeta::new(
        SESSION.parse().unwrap(),
        "2026-12-08T10:00:00Z".into(),
        Some(format!("MARK-session {KEY}")),
        project.clone(),
        "general",
    )
    .write(&dir)
    .unwrap();
    let layout = Layout::new(&project, &Config::default(), &home.paths.data, Some("t1")).unwrap();
    logbook::create(&layout, "2026-12-08").unwrap();
    logbook::update(
        &layout,
        "goal",
        &format!("MARK-logbook {KEY}"),
        false,
        "2026-12-08",
    )
    .unwrap();
    let body = json!({ "goal": format!("MARK-transfer {KEY}"), "now": "writing tests" });
    let front = Front {
        session: "t1",
        date: "2026-12-08",
        status: "partial",
        outcome: None,
    };
    let h = Transfer::build(&front, body.as_object().unwrap()).unwrap();
    transfer::write(&layout, &h, false, std::time::SystemTime::now()).unwrap();
    let entry = Learning {
        kind: "fact".into(),
        confidence: "high".into(),
        content: format!("MARK-memory {KEY}"),
    };
    learn::append(
        &project.join(".busfactory/driver-memory/lead/LEARNINGS.md"),
        &[entry],
        "2026-12-08 by hand",
        &Redactor::new(),
    )
    .unwrap();
    (server, home)
}

#[test]
fn j472_every_tool_is_on_the_default_surface_read_only_and_typed() {
    let (server, _home) = common::server(Caps::default(), Redactor::new());
    let tools = server.tools();
    for name in TOOLS {
        let t = tools
            .iter()
            .find(|t| t.name == name)
            .unwrap_or_else(|| panic!("{name} is not listed"));
        let a = t
            .annotations
            .as_ref()
            .unwrap_or_else(|| panic!("{name} has no annotations"));
        assert_eq!(a.read_only_hint, Some(true), "{name}");
        assert_eq!(a.destructive_hint, Some(false), "{name}");
        assert_eq!(a.open_world_hint, Some(false), "{name}");
        assert_eq!(t.input_schema["type"], "object", "{name}");
        assert_eq!(t.input_schema["additionalProperties"], false, "{name}");
        assert_eq!(
            t.output_schema
                .as_ref()
                .unwrap_or_else(|| panic!("{name} has no outputSchema"))["type"],
            "object",
            "{name}"
        );
    }
}

#[test]
fn j472_a_field_a_tool_does_not_take_is_refused() {
    let (server, _home) = common::server(Caps::default(), Redactor::new());
    for tool in [
        "driver_where",
        "skill_list",
        "config_show",
        "doctor",
        "version",
    ] {
        assert!(
            server.tools().iter().any(|t| t.name == tool),
            "{tool} is not listed"
        );
        let err = server
            .call(
                None,
                tool,
                json!({ "extra": 1 }).as_object().cloned(),
                Instant::now(),
            )
            .unwrap_err();
        assert_eq!(err.code.0, -32602, "{tool}");
    }
}

#[test]
fn j472_driver_show_where_and_stats() {
    let (server, _home) = planted();
    let shown = structured(&server, "driver_show", json!({ "name": "a" }));
    assert_eq!(shown["name"], "a");
    assert!(shown["description"]
        .as_str()
        .unwrap()
        .starts_with("MARK-driver"));
    assert_eq!(
        call(&server, "driver_show", json!({ "name": "nobody" })).is_error,
        Some(true)
    );
    let places = structured(&server, "driver_where", json!({}));
    let scopes: Vec<_> = places["locations"]
        .as_array()
        .unwrap()
        .iter()
        .map(|l| l["scope"].as_str().unwrap())
        .collect();
    assert!(
        scopes.contains(&"project") && scopes.contains(&"builtin"),
        "{scopes:?}"
    );
    let stats = structured(&server, "driver_stats", json!({ "name": "a", "last": 5 }));
    assert_eq!(stats["driver"], "a");
    assert_eq!(stats["shifts"], 0);
    assert_eq!(
        call(&server, "driver_stats", json!({ "name": "nobody" })).is_error,
        Some(true)
    );
}

#[test]
fn j472_skill_list_and_show() {
    let (server, _home) = planted();
    let list = structured(&server, "skill_list", json!({}));
    assert_eq!(list["skills"][0]["name"], "deploy");
    assert_eq!(list["skills"][0]["scope"], "project");
    let shown = structured(&server, "skill_show", json!({ "name": "deploy" }));
    assert!(shown["body"].as_str().unwrap().contains("MARK-skillbody"));
    assert_eq!(
        call(&server, "skill_show", json!({ "name": "nobody" })).is_error,
        Some(true)
    );
}

#[test]
fn j472_account_list_names_the_account_and_never_a_key_or_where_it_lives() {
    let (server, _home) = planted();
    let list = structured(&server, "account_list", json!({}));
    let work = &list["accounts"][0];
    assert_eq!(work["name"], "work");
    assert_eq!(work["provider"], "fake");
    assert_eq!(work["auth"], "env");
    assert_eq!(work["enabled"], true);
    let text = list.to_string();
    assert!(
        !text.contains("WORK_KEY"),
        "the variable that holds the key stays out: {text}"
    );
    assert!(work.get("key_ref").is_none());
}

#[test]
fn j472_saved_sessions_list_and_show() {
    let (server, _home) = planted();
    let list = structured(&server, "saved_session_list", json!({}));
    assert_eq!(list["sessions"][0]["id"], SESSION);
    let shown = structured(&server, "saved_session_show", json!({ "id": SESSION }));
    assert_eq!(shown["session"]["lead"], "general");
    assert_eq!(
        call(&server, "saved_session_show", json!({ "id": "../../etc" })).is_error,
        Some(true)
    );
    assert_eq!(
        call(
            &server,
            "saved_session_show",
            json!({ "id": "01J9ZQ8X3K5M7N2P4R6T8V0W2Z" })
        )
        .is_error,
        Some(true)
    );
}

#[test]
fn j472_transfer_list_and_show_stay_inside_the_transfer_directory() {
    let (server, home) = planted();
    let list = structured(&server, "transfer_list", json!({}));
    let first = &list["transfers"][0];
    assert_eq!(first["topic"], "t1");
    assert!(first["goal"].as_str().unwrap().starts_with("MARK-transfer"));
    let newest = structured(&server, "transfer_show", json!({}));
    assert!(newest["goal"]
        .as_str()
        .unwrap()
        .starts_with("MARK-transfer"));
    let outside = home.path().join("secret.yaml");
    fs::write(&outside, "goal: x\nnow: y\n").unwrap();
    for path in [
        outside.to_string_lossy().into_owned(),
        "/etc/passwd".into(),
        "../../secret.yaml".into(),
    ] {
        assert_eq!(
            call(&server, "transfer_show", json!({ "path": path })).is_error,
            Some(true),
            "{path}"
        );
    }
}

/// The newest of nothing is an empty answer, so a client can call the tool as it is on a fresh
/// setup; a topic the client named that has nothing is still a miss.
#[test]
fn j472_the_newest_transfer_or_logbook_of_nothing_is_an_empty_answer() {
    let (server, _home) = common::server(Caps::default(), Redactor::new());
    let h = structured(&server, "transfer_show", json!({}));
    assert_eq!(h["path"], Value::Null);
    let l = structured(&server, "logbook_show", json!({}));
    assert_eq!(l["topic"], Value::Null);
    assert_eq!(l["sections"], json!({}));
    assert_eq!(
        call(&server, "transfer_show", json!({ "topic": "nope" })).is_error,
        Some(true)
    );
    assert_eq!(
        call(&server, "logbook_show", json!({ "topic": "nope" })).is_error,
        Some(true)
    );
}

#[test]
fn j472_logbook_show_reads_a_topic_and_refuses_a_missing_one() {
    let (server, _home) = planted();
    let l = structured(&server, "logbook_show", json!({ "topic": "t1" }));
    assert_eq!(l["topic"], "t1");
    assert!(l["sections"].to_string().contains("MARK-logbook"));
    assert_eq!(
        call(&server, "logbook_show", json!({ "topic": "nope" })).is_error,
        Some(true)
    );
    assert_eq!(
        call(&server, "logbook_show", json!({ "topic": "../x" })).is_error,
        Some(true)
    );
}

#[test]
fn j472_memory_recall_finds_a_learning() {
    let (server, _home) = planted();
    let hits = structured(
        &server,
        "memory_recall",
        json!({ "query": "memory", "k": 3 }),
    );
    assert!(hits["hits"].to_string().contains("[memory]"), "{hits}");
}

#[test]
fn j472_runs_list_and_inspect_read_the_trace_store() {
    let (server, _home) = planted();
    assert_eq!(
        structured(&server, "recorded_runs_list", json!({}))["runs"],
        json!([])
    );
    assert_eq!(
        call(&server, "recorded_runs_inspect", json!({ "run": "nope" })).is_error,
        Some(true)
    );
    let err = server
        .call(
            None,
            "recorded_runs_inspect",
            json!({ "run": "x", "root": "/tmp" }).as_object().cloned(),
            Instant::now(),
        )
        .unwrap_err();
    assert_eq!(
        err.code.0, -32602,
        "the trace store is fixed, a client cannot point it elsewhere"
    );
}

#[test]
fn j472_config_path_show_and_validate() {
    let (server, home) = planted();
    let p = structured(&server, "config_path", json!({}));
    assert!(p["user"].as_str().unwrap().ends_with("config.toml"));
    assert!(p["project"].as_str().unwrap().ends_with("settings.toml"));
    let shown = structured(&server, "config_show", json!({}));
    assert!(shown["config"].to_string().contains("MARK-account"));
    assert_eq!(
        structured(&server, "config_validate", json!({}))["ok"],
        true
    );
    fs::write(home.paths.config_file(), "this is = = not toml").unwrap();
    let bad = structured(&server, "config_validate", json!({}));
    assert_eq!(bad["ok"], false);
    assert!(bad["error"].as_str().is_some());
}

#[test]
fn j472_schedule_print_renders_and_installs_nothing() {
    let (server, home) = planted();
    let before: Vec<_> = walk(home.path());
    let s = structured(
        &server,
        "timetable_print",
        json!({ "name": "nightly", "bin": "/usr/local/bin/busfactory" }),
    );
    let row = &s["timetables"][0];
    assert_eq!(row["name"], "nightly");
    assert!(row["crontab"].as_str().unwrap().starts_with("0 3 * * * "));
    assert!(row["launchd"]
        .as_str()
        .unwrap()
        .contains("busfactory.nightly"));
    assert!(row["systemd"]["timer"]
        .as_str()
        .unwrap()
        .contains("OnCalendar"));
    assert_eq!(walk(home.path()).len(), before.len(), "no file written");
    assert_eq!(
        call(&server, "timetable_print", json!({ "name": "nope" })).is_error,
        Some(true)
    );
    assert_eq!(
        call(
            &server,
            "timetable_print",
            json!({ "bin": "relative/busfactory" })
        )
        .is_error,
        Some(true)
    );
}

fn walk(dir: &Path) -> Vec<std::path::PathBuf> {
    let mut all = vec![];
    for e in fs::read_dir(dir).into_iter().flatten().flatten() {
        let p = e.path();
        if p.is_dir() {
            all.extend(walk(&p));
        } else if !p.to_string_lossy().contains("/logs/mcp/") {
            all.push(p);
        }
    }
    all
}

#[test]
fn j472_doctor_and_version() {
    let (server, _home) = planted();
    let d = structured(&server, "doctor", json!({}));
    let names: Vec<_> = d["checks"]
        .as_array()
        .unwrap()
        .iter()
        .map(|c| c["name"].as_str().unwrap())
        .collect();
    assert!(
        names.contains(&"build") && names.contains(&"config"),
        "{names:?}"
    );
    assert_eq!(
        structured(&server, "version", json!({}))["version"],
        env!("CARGO_PKG_VERSION")
    );
}

/// One test per tool: the planted key is never in the structured content or the text block, and
/// where the tool shows the field the key sits in, the marker next to it is there.
macro_rules! j472_redaction {
    ($name:ident, $tool:expr, $args:expr, $marker:expr) => {
        #[test]
        fn $name() {
            let (server, _home) = planted();
            let r = call(&server, $tool, $args);
            let all = serde_json::to_string(&r).unwrap();
            assert!(!all.contains(KEY), "{}: the key came out: {all}", $tool);
            let marker: &str = $marker;
            assert!(
                marker.is_empty() || all.contains(marker),
                "{}: expected {marker} in {all}",
                $tool
            );
            assert_ne!(r.is_error, Some(true), "{}: {all}", $tool);
        }
    };
}

j472_redaction!(
    j472_redaction_driver_show,
    "driver_show",
    json!({ "name": "a" }),
    "MARK-driver"
);
j472_redaction!(j472_redaction_driver_where, "driver_where", json!({}), "");
j472_redaction!(
    j472_redaction_driver_stats,
    "driver_stats",
    json!({ "name": "a" }),
    ""
);
j472_redaction!(
    j472_redaction_skill_list,
    "skill_list",
    json!({}),
    "MARK-skill"
);
j472_redaction!(
    j472_redaction_skill_show,
    "skill_show",
    json!({ "name": "deploy" }),
    "MARK-skillbody"
);
j472_redaction!(
    j472_redaction_account_list,
    "account_list",
    json!({}),
    "MARK-account"
);
j472_redaction!(
    j472_redaction_saved_session_list,
    "saved_session_list",
    json!({}),
    "MARK-session"
);
j472_redaction!(
    j472_redaction_saved_session_show,
    "saved_session_show",
    json!({ "id": SESSION }),
    "MARK-session"
);
j472_redaction!(
    j472_redaction_transfer_list,
    "transfer_list",
    json!({}),
    "MARK-transfer"
);
j472_redaction!(
    j472_redaction_transfer_show,
    "transfer_show",
    json!({}),
    "MARK-transfer"
);
j472_redaction!(
    j472_redaction_logbook_show,
    "logbook_show",
    json!({ "topic": "t1" }),
    "MARK-logbook"
);
j472_redaction!(
    j472_redaction_memory_recall,
    "memory_recall",
    json!({ "query": "memory" }),
    "[memory]"
);
j472_redaction!(
    j472_redaction_runs_list,
    "recorded_runs_list",
    json!({}),
    ""
);
j472_redaction!(j472_redaction_config_path, "config_path", json!({}), "");
j472_redaction!(
    j472_redaction_config_show,
    "config_show",
    json!({}),
    "MARK-account"
);
j472_redaction!(
    j472_redaction_config_validate,
    "config_validate",
    json!({}),
    ""
);
j472_redaction!(
    j472_redaction_schedule_print,
    "timetable_print",
    json!({ "bin": "/bin/busfactory" }),
    "MARK-timetable"
);
j472_redaction!(j472_redaction_doctor, "doctor", json!({}), "");
j472_redaction!(j472_redaction_version, "version", json!({}), "");

/// The two that answer with an error carry the client's text, so it is redacted too.
#[test]
fn j472_redaction_runs_inspect_and_a_broken_config() {
    let (server, home) = planted();
    let r = call(
        &server,
        "recorded_runs_inspect",
        json!({ "run": format!("run-{KEY}") }),
    );
    assert_eq!(r.is_error, Some(true));
    assert!(!serde_json::to_string(&r).unwrap().contains(KEY));
    fs::write(home.paths.config_file(), format!("token = {KEY} oops")).unwrap();
    for tool in [
        "config_validate",
        "doctor",
        "config_show",
        "account_list",
        "timetable_print",
    ] {
        let all = serde_json::to_string(&call(&server, tool, json!({}))).unwrap();
        assert!(!all.contains(KEY), "{tool}: {all}");
    }
}
