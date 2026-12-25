//! #283 over MCP: `route_plan` is a seventh read tool that hands a client the compiled plan,
//! the read tools older clients call keep answering inside their schemas for a route in the
//! new format, and none of the write and run trust rules move: a gate still needs
//! `--allow gates`, and a route no runner can run starts nothing.

mod common;

use std::fs;
use std::path::{Path, PathBuf};
use std::time::Instant;

use busfactory_core::driver::discover::discover;
use busfactory_core::route::compile::compile;
use busfactory_core::route::Route;
use busfactory_core::Redactor;
use busfactory_mcp::Caps;
use serde_json::{json, Value};

fn root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../..")
}

fn fixture(rel: &str) -> String {
    fs::read_to_string(root().join(rel)).unwrap()
}

fn project_route(home: &busfactory_testkit::Xdg, name: &str, text: &str) {
    let dir = home.path().join("proj/.busfactory/routes");
    fs::create_dir_all(&dir).unwrap();
    fs::write(dir.join(format!("{name}.toml")), text).unwrap();
}

fn call(server: &busfactory_mcp::Server, tool: &str, args: Value) -> rmcp::model::CallToolResult {
    server
        .call(None, tool, args.as_object().cloned(), Instant::now())
        .unwrap()
}

fn structured(server: &busfactory_mcp::Server, tool: &str, args: Value) -> Value {
    let r = call(server, tool, args);
    assert_ne!(r.is_error, Some(true), "{tool}: {r:?}");
    r.structured_content.expect("structured content")
}

fn text_of(r: &rmcp::model::CallToolResult) -> String {
    serde_json::to_value(r).unwrap()["content"][0]["text"]
        .as_str()
        .unwrap_or_default()
        .to_owned()
}

#[test]
fn route_plan_is_a_read_only_tool_after_the_six_older_ones() {
    let (server, _home) = common::server(Caps::default(), Redactor::new());
    let names: Vec<String> = server
        .tools()
        .iter()
        .map(|t| t.name.to_string())
        .filter(|n| !n.starts_with("capability_"))
        .collect();
    assert_eq!(
        names[..7],
        [
            "route_list",
            "route_get",
            "route_explain",
            "route_validate",
            "route_dry_run",
            "driver_list",
            "route_plan"
        ]
    );
    let plan = server
        .tools()
        .into_iter()
        .find(|t| t.name == "route_plan")
        .unwrap();
    let a = plan.annotations.expect("annotations");
    assert_eq!(
        (a.read_only_hint, a.destructive_hint, a.open_world_hint),
        (Some(true), Some(false), Some(false))
    );
}

#[test]
fn route_plan_gives_the_same_plan_the_compiler_does_by_name_or_as_a_draft() {
    let (server, home) = common::server(Caps::default(), Redactor::new());
    let text = fixture("fixtures/routes/graph/repo-review.toml");
    project_route(&home, "repo-review", &text);
    let by_name = structured(&server, "route_plan", json!({ "name": "repo-review" }));
    let draft = structured(&server, "route_plan", json!({ "toml": text }));
    assert_eq!(by_name["plan_hash"], draft["plan_hash"]);
    let wf = Route::parse("repo-review", &text).unwrap();
    let drivers = discover(
        None,
        &home.path().join("proj"),
        Some(&home.paths.config.join("drivers")),
        &[],
        &[],
    )
    .unwrap()
    .drivers;
    let direct = compile(&wf, &text, &drivers, &Redactor::new()).unwrap();
    assert_eq!(by_name["plan_hash"], direct["plan_hash"]);
    assert_eq!(by_name["stops"][1]["mode"], "native");
}

#[test]
fn route_plan_refuses_an_invalid_or_secret_bearing_route() {
    let (server, home) = common::server(Caps::default(), Redactor::new());
    project_route(
        &home,
        "cycle",
        &fixture("fixtures/routes/graph-invalid/cycle.toml"),
    );
    let r = call(&server, "route_plan", json!({ "name": "cycle" }));
    assert_eq!(r.is_error, Some(true));
    assert!(text_of(&r).contains("cycle"), "{}", text_of(&r));
    let key = format!("sk-ant-{}", "b2".repeat(15));
    let r = call(
        &server,
        "route_plan",
        json!({ "toml": format!("[[stop]]\ndriver = \"plan\"\nprompt = \"{key}\"\n") }),
    );
    assert_eq!(r.is_error, Some(true));
    assert!(!text_of(&r).contains(&key), "{}", text_of(&r));
    // Arguments outside the schema are a protocol error, as for the other read tools.
    let bad = server.call(
        None,
        "route_plan",
        json!({ "name": "x", "toml": "y" }).as_object().cloned(),
        Instant::now(),
    );
    assert!(bad.is_err());
}

#[test]
fn the_older_read_tools_answer_a_graph_route_inside_their_old_schemas() {
    let (server, home) = common::server(Caps::default(), Redactor::new());
    project_route(
        &home,
        "fan-out",
        &fixture("fixtures/routes/graph/fan-out.toml"),
    );
    let got = structured(&server, "route_get", json!({ "name": "fan-out" }));
    for stop in got["route"]["stops"].as_array().unwrap() {
        let keys: Vec<&String> = stop.as_object().unwrap().keys().collect();
        assert!(
            keys.iter()
                .all(|k| ["driver", "prompt", "gate", "retries"].contains(&k.as_str())),
            "{keys:?}"
        );
    }
    let valid = structured(&server, "route_validate", json!({ "name": "fan-out" }));
    assert_eq!(valid["ok"], true, "{valid}");
    let explained = structured(&server, "route_explain", json!({ "name": "fan-out" }));
    // The connections follow the connections: build reads code (stop 2) and tests (stop 3).
    let into_build: Vec<i64> = explained["connections"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|e| e["to"] == 4)
        .map(|e| e["from"].as_i64().unwrap())
        .collect();
    assert_eq!(into_build, [2, 3], "{explained}");
    let dry = structured(
        &server,
        "route_dry_run",
        json!({ "name": "fan-out", "input": "add a flag" }),
    );
    assert_eq!(
        dry["stops"][3]["prompt_rendered"],
        "Build it. Code: <summary of stop 2 (explore)> Tests: <summary of stop 3 (search)>"
    );
}

#[test]
fn a_written_route_with_a_gate_and_the_new_fields_still_needs_allow_gates() {
    let (server, home) = common::server(
        Caps::new(true, false, false, vec![]).unwrap(),
        Redactor::new(),
    );
    fs::create_dir_all(home.path().join("proj/.busfactory")).unwrap();
    let gated = "revision = \"1\"\n[[stop]]\nid = \"a\"\ndriver = \"plan\"\nrequires = [\"repo_read\"]\nprompt = \"p {{input}}\"\n\n[[stop]]\nid = \"b\"\ndriver = \"general\"\nprompt = \"q\"\ngate = \"cargo test\"\n\n[[connection]]\nfrom = \"a\"\nto = \"b\"\n";
    let r = call(
        &server,
        "route_create",
        json!({ "name": "gated", "scope": "project", "toml": gated }),
    );
    assert_eq!(r.is_error, Some(true));
    assert!(text_of(&r).contains("--allow gates"), "{}", text_of(&r));
    assert!(!home
        .path()
        .join("proj/.busfactory/routes/gated.toml")
        .exists());
}

// #353: a child run has no attached session to hand an attached stop to, so route_run refuses
// the route before it spawns anything.
#[cfg(unix)]
#[test]
fn route_run_refuses_a_route_with_an_attached_stop_before_spawning_anything() {
    let (server, home) = common::server(
        Caps::new(false, false, true, vec![]).unwrap(),
        Redactor::new(),
    );
    project_route(
        &home,
        "review-attached",
        &fixture("fixtures/routes/attached/review-attached.toml"),
    );
    let fake_dir = home.path().join("fake");
    fs::create_dir_all(&fake_dir).unwrap();
    let fake = common::fake_busfactory(&fake_dir);
    let server = server.with_runs(busfactory_mcp::ShiftConfig::new(fake, 20.0));
    let rt = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap();
    let r = rt
        .block_on(
            server.call_async(
                None,
                None,
                "route_run",
                json!({ "name": "review-attached", "scope": "project", "input": "ok" })
                    .as_object()
                    .cloned(),
                Instant::now(),
            ),
        )
        .unwrap();
    assert_eq!(r.is_error, Some(true));
    assert!(text_of(&r).contains("attached stop"), "{}", text_of(&r));
    assert!(!fake_dir.join("argv.txt").exists(), "no run was started");
}
