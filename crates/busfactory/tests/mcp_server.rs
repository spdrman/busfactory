//! The conformance suite for `busfactory mcp` (#96, epic #95), written before the server so that the
//! server's PR turns these green instead of shipping tests written to match it. Each test runs
//! against both protocols the server has to answer, `2026-07-28` and `2025-11-25`.
//!
//! With no `mcp` subcommand every test fails at its first request with the server's own words
//! ("unrecognized subcommand 'mcp'") and its exit status, because the client reports a server
//! that closes stdout before it answers instead of failing on a missing field.

mod common;

use std::collections::HashSet;
use std::fs;

use busfactory_core::route::Route;
use busfactory_testkit::xdg_temp;
use common::mcp_client::{lines_that_are_not_json_rpc, mcp_command, McpClient, Protocol};
use common::schema;
use serde_json::{json, Value};

const SERVER_INFO_KEY: &str = "io.modelcontextprotocol/serverInfo";

/// The `serverInfo` of a `server/discover` result (which may carry it in `_meta`) or of an
/// `initialize` result.
fn server_info(result: &Value) -> &Value {
    result
        .get("serverInfo")
        .unwrap_or(&result["_meta"][SERVER_INFO_KEY])
}

/// A client past its handshake (`server/discover` is stateless, so there is nothing to do for
/// `2026-07-28`).
fn client(home: &std::path::Path, p: Protocol, args: &[&str]) -> McpClient {
    McpClient::start(home, p, args)
}

#[test]
fn every_stdout_line_is_json_rpc_even_with_trace_logging() {
    for p in Protocol::BOTH {
        let home = xdg_temp();
        let mut cmd = mcp_command(home.path(), &[]);
        cmd.env("BUSFACTORY_LOG", "trace").env("RUST_LOG", "trace");
        let mut c = McpClient::spawn(cmd, p, home.path());
        match p {
            Protocol::V2026_07_28 => drop(c.discover().expect("server/discover")),
            Protocol::V2025_11_25 => drop(c.initialize_legacy().expect("initialize")),
        }
        c.list_tools();
        c.call("route_list", json!({})).expect("route_list");
        // A method nobody implements still gets one JSON-RPC line back, not a log line.
        let line = json!({ "jsonrpc": "2.0", "id": 900, "method": "no/such/method", "params": {} });
        let answer = c.raw(&line.to_string());
        assert!(answer.get("error").is_some(), "{p:?}: {answer}");
        let (done, lines) = c.finish();
        assert!(lines.len() >= 4, "{p:?}: {lines:?}");
        assert_eq!(
            lines_that_are_not_json_rpc(&lines),
            Vec::<String>::new(),
            "{p:?}"
        );
        assert!(
            done.status.success(),
            "{p:?}: {:?}\n{}",
            done.status,
            done.stderr
        );
        // The trace went somewhere, and it was stderr.
        assert!(
            !done.stderr.is_empty(),
            "{p:?}: RUST_LOG=trace left stderr empty"
        );
    }
}

#[test]
fn discover_and_legacy_initialize_both_answer_with_the_server_name_and_version() {
    let home = xdg_temp();

    let mut c = McpClient::v2026_07_28(home.path(), &[]);
    let found = c.discover().expect("server/discover");
    let info = server_info(&found);
    assert_eq!(info["name"], "busfactory", "{found}");
    assert_eq!(info["version"], env!("CARGO_PKG_VERSION"), "{found}");
    let versions = found["supportedVersions"]
        .as_array()
        .expect("supportedVersions");
    for v in ["2026-07-28", "2025-11-25"] {
        assert!(versions.contains(&json!(v)), "{v} is not in {versions:?}");
    }
    assert!(found["capabilities"]["tools"].is_object(), "{found}");

    let mut c = McpClient::spawn(
        mcp_command(home.path(), &[]),
        Protocol::V2025_11_25,
        home.path(),
    );
    let init = c.initialize_legacy().expect("initialize");
    assert_eq!(init["serverInfo"]["name"], "busfactory", "{init}");
    assert_eq!(
        init["serverInfo"]["version"],
        env!("CARGO_PKG_VERSION"),
        "{init}"
    );
    assert_eq!(init["protocolVersion"], "2025-11-25", "{init}");
    assert!(init["capabilities"]["tools"].is_object(), "{init}");
}

#[test]
fn a_2026_request_without_its_meta_is_minus_32602() {
    let home = xdg_temp();
    let mut c = McpClient::v2026_07_28(home.path(), &[]);
    let version = "io.modelcontextprotocol/protocolVersion";
    let bare = json!({ "jsonrpc": "2.0", "id": 801, "method": "tools/list", "params": {} });
    let no_caps = json!({
        "jsonrpc": "2.0", "id": 802, "method": "tools/list",
        "params": { "_meta": { version: "2026-07-28" } },
    });
    for line in [bare, no_caps] {
        let answer = c.raw(&line.to_string());
        assert_eq!(answer["error"]["code"], -32602, "{line}: {answer}");
    }
}

#[test]
fn tools_list_is_deterministic_and_pages_when_asked() {
    for p in Protocol::BOTH {
        let home = xdg_temp();
        let mut c = client(home.path(), p, &[]);
        let first = c.list_tools();
        assert_eq!(first, c.list_tools(), "{p:?}: two listings differ");
        let names: Vec<&str> = first.iter().map(|t| t["name"].as_str().unwrap()).collect();
        let unique: HashSet<_> = names.iter().collect();
        assert_eq!(
            unique.len(),
            names.len(),
            "{p:?}: a tool is listed twice: {names:?}"
        );

        // A server that pages hands out a cursor on the first page; following it must lead to
        // the rest, with no tool twice. One that does not page has no cursor to follow.
        let page = c.list_tools_page(None).expect("first page");
        let on_first = page["tools"].as_array().unwrap().len();
        assert!(on_first <= names.len(), "{p:?}");
        assert_eq!(
            page.get("nextCursor").is_some(),
            on_first < names.len(),
            "{p:?}: {page}"
        );

        // A cursor the server never handed out is invalid params (the spec's -32602).
        let bad = c
            .list_tools_page(Some("no-such-cursor"))
            .expect_err("a made-up cursor");
        assert_eq!(bad.code, -32602, "{p:?}: {bad:?}");
    }
}

#[test]
fn every_tool_schema_is_valid_2020_12_and_every_result_matches_its_output_schema() {
    let legal_name = regex::Regex::new(r"^[A-Za-z0-9_.-]{1,128}$").unwrap();
    for p in Protocol::BOTH {
        let home = xdg_temp();
        let mut c = client(home.path(), p, &[]);
        let tools = c.list_tools();
        assert!(!tools.is_empty(), "{p:?}: the server lists no tools");
        for tool in &tools {
            let name = tool["name"].as_str().unwrap();
            assert!(
                legal_name.is_match(name),
                "{p:?}: {name} is not a legal tool name"
            );
            let (input, output) = (&tool["inputSchema"], &tool["outputSchema"]);
            assert!(output.is_object(), "{p:?}: {name} has no outputSchema");
            for (which, s) in [("inputSchema", input), ("outputSchema", output)] {
                assert_eq!(
                    schema::lint_2020_12(s),
                    Vec::<String>::new(),
                    "{p:?}: {name} {which}"
                );
                assert_eq!(s["type"], "object", "{p:?}: {name} {which}");
                assert_eq!(s["additionalProperties"], false, "{p:?}: {name} {which}");
            }
            // Hints are set, not left to the protocol's pessimistic defaults.
            for hint in [
                "readOnlyHint",
                "destructiveHint",
                "idempotentHint",
                "openWorldHint",
            ] {
                assert!(
                    tool["annotations"][hint].is_boolean(),
                    "{p:?}: {name} leaves {hint} unset"
                );
            }

            // A tool that needs no arguments can be called as it is, and what comes back has to
            // fit the schema it was listed with, and be mirrored as text.
            if input
                .get("required")
                .and_then(Value::as_array)
                .is_some_and(|r| !r.is_empty())
            {
                continue;
            }
            // `route_validate` and `route_plan` take `name` or `toml` and the schema cannot
            // say "one of", so they get a draft; every other tool here takes nothing.
            let args = match name {
                "route_validate" | "route_plan" => {
                    json!({ "toml": "[[stop]]\ndriver = \"explore\"\nprompt = \"{{input}}\"\n" })
                }
                _ => json!({}),
            };
            let result = c
                .call(name, args)
                .unwrap_or_else(|e| panic!("{p:?}: {name}: {e:?}"));
            assert_ne!(result["isError"], true, "{p:?}: {name}: {result}");
            let structured = &result["structuredContent"];
            assert_eq!(
                schema::check_against(output, structured),
                Vec::<String>::new(),
                "{p:?}: {name}: {structured}"
            );
            let text = result["content"][0]["text"].as_str().expect("a text block");
            // A tool that returns text from files puts a one-line data header above the JSON.
            let body = if text.starts_with("The following is") {
                text.split_once('\n').map_or("", |x| x.1)
            } else {
                text
            };
            assert_eq!(
                &serde_json::from_str::<Value>(body).unwrap(),
                structured,
                "{p:?}: {name}"
            );
        }
    }
}

#[test]
fn an_unknown_tool_is_minus_32602() {
    for p in Protocol::BOTH {
        let home = xdg_temp();
        let mut c = client(home.path(), p, &[]);
        let e = c
            .call("no_such_tool", json!({}))
            .expect_err("an unknown tool");
        assert_eq!(e.code, -32602, "{p:?}: {e:?}");
    }
}

#[test]
fn the_default_flags_list_no_write_or_run_tool() {
    let off = [
        "route_create",
        "route_update",
        "route_run",
        "driver_run",
        "execution_status",
        "execution_cancel",
    ];
    for p in Protocol::BOTH {
        let home = xdg_temp();
        let mut c = client(home.path(), p, &[]);
        let names: Vec<String> = c
            .list_tools()
            .iter()
            .map(|t| t["name"].as_str().unwrap().to_owned())
            .collect();
        assert!(names.iter().any(|n| n == "route_list"), "{p:?}: {names:?}");
        for n in off {
            assert!(
                !names.iter().any(|x| x == n),
                "{p:?}: {n} is listed by default"
            );
            // Off is the same as unknown: the client never sees a tool it cannot call.
            let e = c.call(n, json!({})).expect_err(n);
            assert_eq!(e.code, -32602, "{p:?}: {n}: {e:?}");
        }
    }
}

#[test]
fn the_list_scenario_matches_its_golden_transcript() {
    for p in Protocol::BOTH {
        let home = xdg_temp();
        let dir = home.path().join("proj/.busfactory/routes");
        fs::create_dir_all(&dir).unwrap();
        fs::write(
            dir.join("ship.toml"),
            "name = \"ship\"\ndescription = \"Plan, build, check\"\n\n\
             [[stop]]\ndriver = \"plan\"\nprompt = \"Plan this: {{input}}\"\n\n\
             [[stop]]\ndriver = \"build\"\nprompt = \"Build it: {{prev.summary}}\"\n",
        )
        .unwrap();
        let mut c = client(home.path(), p, &[]);
        c.list_tools();
        let r = c.call("route_list", json!({})).expect("route_list");
        assert_eq!(
            r["structuredContent"]["routes"][0]["name"], "ship",
            "{p:?}: {r}"
        );
        c.transcript.assert_matches("list");
    }
}

#[test]
fn the_read_scenarios_match_their_golden_transcripts() {
    for (scenario, tool, args) in [
        ("get", "route_get", json!({ "name": "fix" })),
        ("explain", "route_explain", json!({ "name": "fix" })),
        (
            "validate-good",
            "route_validate",
            json!({ "toml": "[[stop]]\ndriver = \"explore\"\nprompt = \"{{input}}\"\n" }),
        ),
        (
            "validate-bad",
            "route_validate",
            json!({ "toml": "[[stop]]\ndriver = \"nobody\"\nprompt = \"{{input}}\"\n" }),
        ),
        (
            "dry-run",
            "route_dry_run",
            json!({ "name": "fix", "input": "login fails" }),
        ),
        ("drivers", "driver_list", json!({})),
    ] {
        for p in Protocol::BOTH {
            let home = xdg_temp();
            let dir = home.path().join("proj/.busfactory/routes");
            fs::create_dir_all(&dir).unwrap();
            fs::write(
                dir.join("fix.toml"),
                include_str!("../../../crates/busfactory-core/assets/routes/fix.toml"),
            )
            .unwrap();
            let mut c = client(home.path(), p, &[]);
            let r = c
                .call(tool, args.clone())
                .unwrap_or_else(|e| panic!("{p:?}: {tool}: {e:?}"));
            assert_ne!(r["isError"], true, "{p:?}: {tool}: {r}");
            c.transcript.assert_matches(scenario);
        }
    }
}

#[test]
fn the_resource_and_prompt_scenarios_match_their_golden_transcripts() {
    for p in Protocol::BOTH {
        let home = xdg_temp();
        let dir = home.path().join("proj/.busfactory/routes");
        fs::create_dir_all(&dir).unwrap();
        fs::write(
            dir.join("fix.toml"),
            include_str!("../../../crates/busfactory-core/assets/routes/fix.toml"),
        )
        .unwrap();
        let mut c = client(home.path(), p, &[]);
        c.request("resources/list", json!({}))
            .expect("resources/list");
        c.request("resources/templates/list", json!({}))
            .expect("resources/templates/list");
        c.read_resource("busfactory://routes/project/fix")
            .expect("a route resource");
        c.read_resource("busfactory://schema/route")
            .expect("the schema resource");
        assert_eq!(
            c.read_resource("busfactory://routes/project/%2e%2e")
                .expect_err("a path-shaped name")
                .code,
            -32602
        );
        c.list_prompts().expect("prompts/list");
        c.get_prompt("review_route", json!({ "name": "fix" }))
            .expect("review_route");
        c.transcript.assert_matches("resources-prompts");
    }
}

const SHIP: &str = "name = \"ship\"\ndescription = \"Plan, then build\"\n\n\
    [[stop]]\ndriver = \"explore\"\nprompt = \"Look: {{input}}\"\n\n\
    [[stop]]\ndriver = \"plan\"\nprompt = \"Plan: {{prev.summary}}\"\n";

#[test]
fn write_tools_are_absent_without_the_flag_and_present_with_it() {
    let names = |c: &mut McpClient| -> Vec<String> {
        c.list_tools()
            .iter()
            .map(|t| t["name"].as_str().unwrap().to_owned())
            .collect()
    };
    for p in Protocol::BOTH {
        let home = xdg_temp();
        fs::create_dir_all(home.path().join("proj/.busfactory")).unwrap();
        let mut c = client(home.path(), p, &[]);
        assert!(
            !names(&mut c)
                .iter()
                .any(|n| n.starts_with("route_c") || n == "route_update"),
            "{p:?}"
        );
        let args = json!({ "name": "x", "scope": "project", "toml": SHIP });
        assert_eq!(
            c.call("route_create", args.clone()).unwrap_err().code,
            -32602,
            "{p:?}"
        );

        let mut c = client(home.path(), p, &["--allow", "write"]);
        let listed = names(&mut c);
        for n in ["route_create", "route_update"] {
            assert!(listed.iter().any(|x| x == n), "{p:?}: {n} in {listed:?}");
        }
        // A gate is refused without the second flag and written with it.
        let gated = format!("{SHIP}gate = \"cargo test\"\n");
        let args = json!({ "name": "gated", "scope": "project", "toml": gated });
        let refused = c
            .call("route_create", args.clone())
            .expect("a tool error, not a protocol one");
        assert_eq!(refused["isError"], true, "{p:?}: {refused}");
        assert!(!home
            .path()
            .join("proj/.busfactory/routes/gated.toml")
            .exists());
        let mut c = client(home.path(), p, &["--allow", "write", "--allow", "gates"]);
        let made = c.call("route_create", args).expect("create");
        assert_ne!(made["isError"], true, "{p:?}: {made}");
        assert!(home
            .path()
            .join("proj/.busfactory/routes/gated.toml")
            .is_file());
        // `--allow gates` alone is a usage error.
        let out = common::busfactory(home.path(), &["mcp", "--allow", "gates"]);
        assert_eq!(out.status.code(), Some(2));
    }
}

#[test]
fn the_create_update_conflict_scenario_matches_its_golden_transcript() {
    // Without the provenance line the revision is a function of the text alone, so the golden
    // file is the same on every machine.
    for p in Protocol::BOTH {
        let home = xdg_temp();
        fs::create_dir_all(home.path().join("proj/.busfactory")).unwrap();
        let mut c = client(home.path(), p, &["--allow", "write", "--no-provenance"]);
        c.list_tools();
        let created = c
            .call(
                "route_create",
                json!({ "name": "ship", "scope": "project", "toml": SHIP }),
            )
            .expect("create");
        let rev1 = created["structuredContent"]["revision"]
            .as_str()
            .expect("a revision")
            .to_owned();
        let v2 = SHIP.replace("Plan, then build", "Plan, build, check");
        let first = c
            .call("route_update", json!({ "name": "ship", "scope": "project", "toml": v2, "expected_revision": rev1 }))
            .expect("update");
        let rev2 = first["structuredContent"]["revision"]
            .as_str()
            .expect("a revision")
            .to_owned();
        assert_ne!(rev1, rev2);
        // The same revision again: the conflict names the one the first update produced.
        let v3 = SHIP.replace("Plan, then build", "other");
        let second = c
            .call("route_update", json!({ "name": "ship", "scope": "project", "toml": v3, "expected_revision": rev1 }))
            .expect("update");
        assert_eq!(second["isError"], true, "{p:?}: {second}");
        assert!(second.to_string().contains(&rev2), "{p:?}: {second}");
        let read =
            fs::read_to_string(home.path().join("proj/.busfactory/routes/ship.toml")).unwrap();
        assert_eq!(read, v2);
        c.transcript.assert_matches("create_update_conflict");
    }
}

/// Polls `execution_status` until the run has an exit code and has left `running`: the exit code is
/// read off the child's last event, a moment before the process is reaped and the status settles.
fn finished(c: &mut McpClient, run: &str) -> Value {
    for _ in 0..120 {
        let r = c
            .call(
                "execution_status",
                json!({ "execution": run, "wait_ms": 5000 }),
            )
            .expect("execution_status");
        assert_ne!(r["isError"], true, "{r}");
        let body = &r["structuredContent"];
        if !body["exit_code"].is_null()
            && !matches!(body["status"].as_str(), Some("starting" | "running"))
        {
            return body.clone();
        }
    }
    panic!("the run never finished");
}

#[test]
fn the_run_status_cancel_scenario_matches_its_golden_transcript() {
    for p in Protocol::BOTH {
        let home = xdg_temp();
        let dir = home.path().join("proj/.busfactory/routes");
        fs::create_dir_all(&dir).unwrap();
        fs::write(dir.join("ship.toml"), SHIP).unwrap();
        let mut c = client(home.path(), p, &["--allow", "run"]);
        let names: Vec<String> = c
            .list_tools()
            .iter()
            .map(|t| t["name"].as_str().unwrap().to_owned())
            .collect();
        for n in [
            "route_run",
            "driver_run",
            "execution_status",
            "execution_cancel",
        ] {
            assert!(names.iter().any(|x| x == n), "{p:?}: {n} in {names:?}");
        }
        // Read-only until the first run: no session exists yet.
        assert!(
            !home
                .path()
                .join(".local/share/busfactory/sessions")
                .exists(),
            "{p:?}"
        );
        let started = c
            .call(
                "route_run",
                json!({ "name": "ship", "scope": "project", "input": "the repo" }),
            )
            .expect("route_run");
        assert_eq!(
            started["structuredContent"]["status"], "starting",
            "{started}"
        );
        let run = started["structuredContent"]["execution"]
            .as_str()
            .unwrap()
            .to_owned();
        let done = finished(&mut c, &run);
        assert_eq!(done["exit_code"], 0, "{p:?}: {done}");
        assert_eq!(done["status"], "completed", "{p:?}: {done}");
        assert!(done["session"].is_string(), "{done}");

        // How many polls it took depends on timing, so the golden file starts here: the final
        // status, a cancel of the finished run (which changes nothing), and an unknown handle.
        c.transcript = common::transcript::Transcript::new(home.path());
        c.call("execution_status", json!({ "execution": run }))
            .expect("execution_status");
        let cancelled = c
            .call("execution_cancel", json!({ "execution": run }))
            .expect("execution_cancel");
        assert_eq!(
            cancelled["structuredContent"]["status"], "completed",
            "{cancelled}"
        );
        let unknown = c
            .call(
                "execution_status",
                json!({ "execution": "execution-00000000000000000000000000" }),
            )
            .expect("unknown");
        assert_eq!(unknown["isError"], true, "{unknown}");
        c.transcript.assert_matches("run_status_cancel");
    }
}

#[test]
fn the_run_resources_scenario_matches_its_golden_transcript() {
    for p in Protocol::BOTH {
        let home = xdg_temp();
        let dir = home.path().join("proj/.busfactory/routes");
        fs::create_dir_all(&dir).unwrap();
        fs::write(dir.join("ship.toml"), SHIP).unwrap();
        let mut c = client(home.path(), p, &["--allow", "run"]);
        c.list_tools();
        let started = c
            .call(
                "route_run",
                json!({ "name": "ship", "scope": "project", "input": "the repo" }),
            )
            .expect("route_run");
        let run = started["structuredContent"]["execution"]
            .as_str()
            .unwrap()
            .to_owned();
        let done = finished(&mut c, &run);
        assert_eq!(done["status"], "completed", "{p:?}: {done}");

        // The golden file starts after the polling, which depends on timing.
        c.transcript = common::transcript::Transcript::new(home.path());
        c.request("resources/templates/list", json!({}))
            .expect("resources/templates/list");
        c.request("resources/list", json!({}))
            .expect("resources/list");
        c.read_resource(&format!("busfactory://executions/{run}"))
            .expect("the status resource");
        c.read_resource(&format!("busfactory://executions/{run}/log"))
            .expect("the log resource");
        let foreign = c
            .read_resource("busfactory://executions/execution-00000000000000000000000000")
            .expect_err("a foreign handle");
        assert_eq!(foreign.code, -32602, "{p:?}");
        c.transcript.assert_matches("run_resources");
    }

    // Without the flag the same uris do not exist.
    let home = xdg_temp();
    let mut c = client(home.path(), Protocol::V2026_07_28, &[]);
    let r = c
        .request("resources/templates/list", json!({}))
        .expect("resources/templates/list");
    assert!(!r.to_string().contains("busfactory://executions"), "{r}");
    assert_eq!(
        c.read_resource("busfactory://executions/execution-x")
            .expect_err("off")
            .code,
        -32602
    );
}

/// #183: the write round trip against the binary. What `route_create` wrote is what
/// `route_get` returns (byte for byte, with the provenance line on top), it parses, the
/// revision `create` gave is the one `get` gives and the one `update` insists on, and
/// `busfactory route list --json` shows the file.
#[test]
fn the_write_round_trip_matches_what_get_returns_and_the_cli_lists_it() {
    const PROVENANCE: &str = "# written through busfactory mcp, ";
    for p in Protocol::BOTH {
        let home = xdg_temp();
        fs::create_dir_all(home.path().join("proj/.busfactory")).unwrap();
        let on_disk = home.path().join("proj/.busfactory/routes/ship.toml");
        let mut c = client(home.path(), p, &["--allow", "write"]);
        c.list_tools();

        let draft = c
            .call("route_validate", json!({ "toml": SHIP }))
            .expect("validate a draft");
        assert_eq!(draft["structuredContent"]["ok"], true, "{p:?}: {draft}");

        let made = c
            .call(
                "route_create",
                json!({ "name": "ship", "scope": "project", "toml": SHIP }),
            )
            .expect("create");
        assert_ne!(made["isError"], true, "{p:?}: {made}");
        let rev1 = made["structuredContent"]["revision"]
            .as_str()
            .expect("a revision")
            .to_owned();

        let got = c
            .call("route_get", json!({ "name": "ship", "scope": "project" }))
            .expect("get");
        let text = got["structuredContent"]["toml"]
            .as_str()
            .expect("the file text")
            .to_owned();
        assert_eq!(
            text,
            fs::read_to_string(&on_disk).unwrap(),
            "{p:?}: get is not the file"
        );
        assert_eq!(got["structuredContent"]["revision"], rev1.as_str(), "{p:?}");
        let (first, rest) = text.split_once('\n').expect("a provenance line and a body");
        assert!(first.starts_with(PROVENANCE), "{p:?}: {first}");
        assert_eq!(rest, SHIP, "{p:?}: the body is not what was submitted");
        let parsed = Route::parse("ship", &text).expect("the written file parses");
        assert_eq!(parsed.stops.len(), 2);
        assert_eq!(
            fs::read_dir(on_disk.parent().unwrap()).unwrap().count(),
            1,
            "{p:?}: a temp file is left"
        );

        // An update with the revision goes through and keeps the first line; the old revision
        // then conflicts and writes nothing.
        let v2 = SHIP.replace("Plan, then build", "Plan, build, check");
        let updated = c
            .call("route_update", json!({ "name": "ship", "scope": "project", "toml": v2, "expected_revision": rev1 }))
            .expect("update");
        assert_ne!(updated["isError"], true, "{p:?}: {updated}");
        let rev2 = updated["structuredContent"]["revision"]
            .as_str()
            .unwrap()
            .to_owned();
        assert_ne!(rev1, rev2);
        let now = fs::read_to_string(&on_disk).unwrap();
        assert_eq!(now.split_once('\n').unwrap(), (first, v2.as_str()), "{p:?}");
        let stale = c
            .call("route_update", json!({ "name": "ship", "scope": "project", "toml": SHIP, "expected_revision": rev1 }))
            .expect("a tool error");
        assert_eq!(stale["isError"], true, "{p:?}: {stale}");
        assert_eq!(
            fs::read_to_string(&on_disk).unwrap(),
            now,
            "{p:?}: a stale update wrote"
        );

        let checked = c
            .call(
                "route_validate",
                json!({ "name": "ship", "scope": "project" }),
            )
            .expect("validate");
        assert_eq!(checked["structuredContent"]["ok"], true, "{p:?}: {checked}");
        let listed = c.call("route_list", json!({})).expect("list");
        assert!(listed.to_string().contains("\"ship\""), "{p:?}: {listed}");

        // The CLI sees the same file.
        let out = common::busfactory(home.path(), &["route", "list", "--json"]);
        assert!(
            out.status.success(),
            "{}",
            String::from_utf8_lossy(&out.stderr)
        );
        let rows: Vec<Value> = serde_json::from_slice(&out.stdout).unwrap();
        let row = rows
            .iter()
            .find(|r| r["name"] == "ship")
            .unwrap_or_else(|| panic!("{p:?}: ship not in {rows:?}"));
        assert_eq!(row["stops"], json!(["explore", "plan"]), "{p:?}");
        assert_eq!(row["description"], "Plan, build, check", "{p:?}");
        assert!(row.get("error").is_none_or(Value::is_null), "{p:?}: {row}");
    }
}

/// Every file named `name` below `dir`.
fn find(dir: &std::path::Path, name: &str, out: &mut Vec<std::path::PathBuf>) {
    for e in fs::read_dir(dir).into_iter().flatten().flatten() {
        let path = e.path();
        if path.is_dir() {
            find(&path, name, out);
        } else if path.file_name().is_some_and(|n| n == name) {
            out.push(path);
        }
    }
}

/// #183: the run round trip against the binary, on the fake provider: `starting` to `completed`
/// through `execution_status`, the report at `busfactory://executions/{run}/log`, the commit log in the session
/// directory, a cancel of the finished run that changes nothing, and one audit line per call.
#[test]
fn the_run_round_trip_leaves_a_session_a_log_resource_and_one_audit_line_per_call() {
    for p in Protocol::BOTH {
        let home = xdg_temp();
        let dir = home.path().join("proj/.busfactory/routes");
        fs::create_dir_all(&dir).unwrap();
        fs::write(dir.join("ship.toml"), SHIP).unwrap();
        let mut c = client(home.path(), p, &["--allow", "run"]);
        c.list_tools();
        let mut tools: Vec<&str> = Vec::new();
        let mut reads = 0;

        let started = c
            .call(
                "route_run",
                json!({ "name": "ship", "scope": "project", "input": "the repo" }),
            )
            .expect("route_run");
        tools.push("route_run");
        assert_eq!(
            started["structuredContent"]["status"], "starting",
            "{p:?}: {started}"
        );
        let run = started["structuredContent"]["execution"]
            .as_str()
            .unwrap()
            .to_owned();

        let mut seen = vec!["starting".to_owned()];
        let done = loop {
            let r = c
                .call(
                    "execution_status",
                    json!({ "execution": run, "wait_ms": 5000 }),
                )
                .expect("execution_status");
            tools.push("execution_status");
            assert_ne!(r["isError"], true, "{p:?}: {r}");
            let body = r["structuredContent"].clone();
            let status = body["status"].as_str().unwrap().to_owned();
            if seen.last() != Some(&status) {
                seen.push(status.clone());
            }
            if !body["exit_code"].is_null() && !matches!(status.as_str(), "starting" | "running") {
                break body;
            }
            assert!(
                tools.len() < 200,
                "{p:?}: the run never finished, saw {seen:?}"
            );
        };
        assert_eq!(done["status"], "completed", "{p:?}: {done}");
        assert_eq!(done["exit_code"], 0, "{p:?}: {done}");
        assert_eq!(seen.first().map(String::as_str), Some("starting"));
        assert_eq!(seen.last().map(String::as_str), Some("completed"));
        let session = done["session"].as_str().expect("a session id").to_owned();

        let log = c
            .read_resource(&format!("busfactory://executions/{run}/log"))
            .expect("the log resource");
        reads += 1;
        let log_text = log["contents"][0]["text"].as_str().expect("log text");
        assert!(
            log_text.contains("Done."),
            "{p:?}: the fake provider's report is not in the log: {log_text}"
        );
        let status_res = c
            .read_resource(&format!("busfactory://executions/{run}"))
            .expect("the status resource");
        reads += 1;
        assert!(
            status_res.to_string().contains("completed"),
            "{p:?}: {status_res}"
        );

        let cancelled = c
            .call("execution_cancel", json!({ "execution": run }))
            .expect("execution_cancel");
        tools.push("execution_cancel");
        assert_eq!(
            cancelled["structuredContent"]["status"], "completed",
            "{p:?}: {cancelled}"
        );

        // The session directory the run made holds the commit log.
        let mut logs = Vec::new();
        find(home.path(), "commits.jsonl.zst", &mut logs);
        assert_eq!(logs.len(), 1, "{p:?}: {logs:?}");
        assert!(
            logs[0].to_string_lossy().contains(&session),
            "{p:?}: {logs:?} is not session {session}"
        );

        // One audit line for the server start and one for each call and each resource read.
        let (finished, lines) = c.finish();
        assert!(finished.status.success(), "{p:?}: {}", finished.stderr);
        assert_eq!(
            lines_that_are_not_json_rpc(&lines),
            Vec::<String>::new(),
            "{p:?}"
        );
        let mut files: Vec<_> = fs::read_dir(home.path().join(".local/state/busfactory/logs/mcp"))
            .expect("the audit directory")
            .flatten()
            .map(|e| e.path())
            .collect();
        files.sort();
        assert_eq!(
            files.len(),
            1,
            "{p:?}: one audit file per process: {files:?}"
        );
        let audit: Vec<Value> = fs::read_to_string(&files[0])
            .unwrap()
            .lines()
            .map(|l| serde_json::from_str(l).unwrap())
            .collect();
        assert_eq!(audit[0]["method"], "server/start");
        assert_eq!(audit[0]["args"]["run"], true, "{p:?}: {}", audit[0]);
        let calls: Vec<&str> = audit
            .iter()
            .filter(|l| l["method"] == "tools/call")
            .map(|l| l["tool"].as_str().unwrap())
            .collect();
        assert_eq!(
            calls, tools,
            "{p:?}: one audit line per tool call, in order"
        );
        let resource_reads = audit
            .iter()
            .filter(|l| l["method"] == "resources/read")
            .count();
        assert_eq!(resource_reads, reads, "{p:?}");
        assert_eq!(audit.len(), 1 + tools.len() + reads, "{p:?}: {audit:?}");
        assert!(audit
            .iter()
            .filter(|l| l["tool"] == "route_run")
            .all(|l| l["execution"].is_string() || l["ok"] == true));
    }
}
