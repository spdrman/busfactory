use std::collections::BTreeSet;
use std::sync::Arc;

use busfactory_core::mcp_caps::ALL;
use busfactory_core::mcp_tools::{by_name, Confirmation, Needs, TABLE};

use crate::{cmd, every_tool, listing, Caps};

#[test]
fn every_listed_tool_has_a_row_and_every_row_is_listed() {
    let listed: BTreeSet<String> = every_tool().iter().map(|t| t.name.to_string()).collect();
    let rows: BTreeSet<String> = TABLE.iter().map(|r| r.name.to_owned()).collect();
    let without_row: Vec<_> = listed.difference(&rows).collect();
    let without_tool: Vec<_> = rows.difference(&listed).collect();
    assert!(
        without_row.is_empty(),
        "listed with no row: {without_row:?}"
    );
    assert!(
        without_tool.is_empty(),
        "a row with no tool: {without_tool:?}"
    );
}

#[test]
fn with_nothing_on_only_the_always_rows_are_listed() {
    let listed: BTreeSet<String> = listing(&Caps::default(), false, false, false, false)
        .iter()
        .map(|t| t.name.to_string())
        .collect();
    let always: BTreeSet<String> = TABLE
        .iter()
        .filter(|r| r.needs == Needs::Always)
        .map(|r| r.name.to_owned())
        .collect();
    assert_eq!(listed, always);
    assert_eq!(listed.len(), 37);
}

#[test]
fn a_command_tool_asks_first_exactly_when_it_writes() {
    for c in &cmd::CMDS {
        let row = by_name(c.tool).unwrap_or_else(|| panic!("{} has no row", c.tool));
        assert_eq!(row.needs, Needs::Cap(c.cap), "{}", c.tool);
        assert_eq!(
            row.confirmation != Confirmation::None,
            c.writes,
            "{}",
            c.tool
        );
    }
}

#[test]
fn the_server_needs_a_session_for_exactly_the_session_capabilities() {
    let session_caps = [
        "session-list",
        "session-status",
        "session-send",
        "session-command",
        "session-cancel",
        "session-transcript",
        "permission",
        "attach",
        "present",
        "attach-run",
    ];
    for cap in ALL {
        let mut caps = Caps::default();
        caps.allow(cap).unwrap();
        assert_eq!(caps.session(), session_caps.contains(&cap), "{cap}");
    }
}

#[test]
fn every_argument_the_mcp_page_names_is_one_the_tool_takes() {
    let page = include_str!("../../../docs/MCP.md");
    let tools = every_tool();
    let mut fenced = false;
    let mut wrong = Vec::new();
    for line in page.lines() {
        if line.starts_with("```") {
            fenced = !fenced;
        }
        if fenced {
            continue;
        }
        for span in line.split('`').skip(1).step_by(2) {
            let Some((name, rest)) = span.split_once(" {") else {
                continue;
            };
            let Some(inner) = rest.strip_suffix('}') else {
                continue;
            };
            let Some(tool) = tools.iter().find(|t| t.name == name) else {
                continue;
            };
            let documented: BTreeSet<String> = inner
                .split(',')
                .filter_map(|a| a.trim().trim_end_matches('?').split(':').next())
                .map(|a| a.trim().to_owned())
                .filter(|a| !a.is_empty())
                .collect();
            let takes: BTreeSet<String> = tool
                .input_schema
                .get("properties")
                .and_then(|p| p.as_object())
                .map(|p| p.keys().cloned().collect())
                .unwrap_or_default();
            let required: BTreeSet<String> = tool
                .input_schema
                .get("required")
                .and_then(|r| r.as_array())
                .map(|r| {
                    r.iter()
                        .filter_map(|v| v.as_str().map(str::to_owned))
                        .collect()
                })
                .unwrap_or_default();
            for extra in documented.difference(&takes) {
                wrong.push(format!(
                    "{name}: the page names {extra}, the tool takes {takes:?}"
                ));
            }
            for missing in required.difference(&documented) {
                wrong.push(format!(
                    "{name}: the tool needs {missing}, the page does not name it"
                ));
            }
        }
    }
    assert!(wrong.is_empty(), "{wrong:#?}");
}

struct OneSession;

impl crate::SessionLink for OneSession {
    fn list(&self) -> Result<serde_json::Value, String> {
        Ok(serde_json::json!({ "sessions": [] }))
    }

    fn target(&self) -> Result<String, String> {
        Ok("01JCABCDEF0123456789XYZABC".into())
    }

    fn call(&self, _: &str, _: serde_json::Value) -> Result<serde_json::Value, String> {
        Ok(serde_json::json!({}))
    }
}

fn sample_arguments(tool: &rmcp::model::Tool, journey: &str) -> serde_json::Value {
    let schema = &tool.input_schema;
    let required: Vec<&str> = schema
        .get("required")
        .and_then(|r| r.as_array())
        .into_iter()
        .flatten()
        .filter_map(|v| v.as_str())
        .collect();
    let mut args = serde_json::Map::new();
    for key in required {
        let kind = schema["properties"][key]["type"]
            .as_str()
            .unwrap_or("string");
        let value = match (key, kind) {
            ("journey_id", _) => serde_json::json!(journey),
            ("name", _) => serde_json::json!("ship"),
            (_, "array") => serde_json::json!([]),
            (_, "integer" | "number") => serde_json::json!(1),
            (_, "boolean") => serde_json::json!(true),
            (_, "object") => serde_json::json!({}),
            _ => serde_json::json!("x"),
        };
        args.insert(key.to_owned(), value);
    }
    serde_json::Value::Object(args)
}

#[test]
fn every_tool_that_asks_before_it_acts_gets_a_form_for_the_arguments_its_own_schema_names() {
    let home = busfactory_testkit::xdg_temp();
    let project = home.path().join("proj");
    std::fs::create_dir_all(&project).unwrap();
    let mut caps = Caps::default();
    for cap in ALL {
        caps.allow(cap).unwrap();
    }
    let server = crate::Server::new(
        caps,
        project,
        &home.paths,
        Some(home.path().join("home")),
        busfactory_core::Redactor::new(),
    )
    .unwrap()
    .with_session(Arc::new(OneSession))
    .with_runs(crate::ShiftConfig::new("busfactory".into(), 5.0));
    let journey = "0194a1b2-c3d4-7e5f-8a9b-0c1d2e3f4a5b";
    let journal = server.journals.join(journey);
    std::fs::create_dir_all(&journal).unwrap();
    std::fs::write(
        journal.join("plan.json"),
        serde_json::json!({ "route": { "name": "crossing" } }).to_string(),
    )
    .unwrap();

    let tools = every_tool();
    let mut asked = 0;
    let mut silent = Vec::new();
    for row in TABLE.iter().filter(|r| {
        r.confirmation != Confirmation::None
            && !r.name.starts_with("extension_")
            && ![
                "depot_lab_host",
                "depot_disk_probe",
                "depot_setup_apply",
                "depot_guard_update",
                "depot_yard_maintain",
                "depot_bus_check_out",
                "driver_eval",
                "route_install",
                "driver_import",
                "skill_import",
            ]
            .contains(&r.name)
    }) {
        let tool = tools
            .iter()
            .find(|t| t.name == row.name)
            .unwrap_or_else(|| panic!("{} is in the table and not listed", row.name));
        let args = match row.name {
            "depot_cache_drop" => serde_json::json!({ "key": "k" }),
            _ => sample_arguments(tool, journey),
        };
        match server.confirmation_form(row.name, &args) {
            Some(_) => {
                asked += 1;
                let sealed = server
                    .confirmation_ask(row.name, &args, None)
                    .and_then(|ask| ask.request_state);
                let mut moved = args.clone();
                moved["moved_after_the_question"] = serde_json::json!(1);
                let yes = std::collections::BTreeMap::from([(
                    "confirm".to_owned(),
                    serde_json::json!({ "action": "accept", "content": { "name": "x" } }),
                )]);
                if let Some(state) = sealed {
                    assert!(
                        server
                            .confirmation_resume(row.name, &moved, None, &state, Some(&yes))
                            .is_err(),
                        "{}: changed arguments after the question were accepted",
                        row.name
                    );
                }
            }
            None if crate::RESOLVING_TOOLS.contains(&row.name)
                || crate::SESSION_PLANNED_TOOLS.contains(&row.name) => {}
            None => silent.push(format!("{} with {args}", row.name)),
        }
    }
    assert!(silent.is_empty(), "no form for: {silent:#?}");
    assert!(asked >= 14, "only {asked} tools ask");

    for unfindable in [
        serde_json::json!({ "journey_id": "" }),
        serde_json::json!({ "journey_id": 7 }),
        serde_json::json!({ "journey_id": null }),
        serde_json::json!({ "journey_id": "not-an-id" }),
        serde_json::json!({ "journey_id": "0194a1b2-0000-7000-8000-000000000000" }),
        serde_json::json!({}),
    ] {
        assert!(
            server
                .confirmation_form("journey_resume", &unfindable)
                .is_none(),
            "{unfindable}"
        );
    }
    std::fs::write(journal.join("plan.json"), "{}").unwrap();
    assert!(
        server
            .confirmation_form(
                "journey_resume",
                &serde_json::json!({ "journey_id": journey })
            )
            .is_none(),
        "a plan with no route name"
    );
}

fn probe_server(home: &busfactory_testkit::Xdg) -> crate::Server {
    let project = home.path().join("proj");
    std::fs::create_dir_all(&project).unwrap();
    let mut caps = Caps::default();
    for cap in ALL {
        caps.allow(cap).unwrap();
    }
    crate::Server::new(
        caps,
        project,
        &home.paths,
        Some(home.path().join("home")),
        busfactory_core::Redactor::new(),
    )
    .unwrap()
    .with_session(Arc::new(OneSession))
    .with_runs(crate::ShiftConfig::new("busfactory".into(), 5.0))
}

#[test]
fn every_tool_reads_exactly_the_arguments_its_own_schema_names() {
    let home = busfactory_testkit::xdg_temp();
    let server = probe_server(&home).with_confirm(crate::ConfirmConfig {
        elicit: false,
        ..crate::ConfirmConfig::default()
    });
    let mut at = std::time::Instant::now();
    let (mut matched, mut mismatched, mut unread) = (0, Vec::new(), Vec::new());
    for tool in server.tools() {
        at += std::time::Duration::from_secs(120);
        let mut probe = sample_arguments(&tool, "0194a1b2-c3d4-7e5f-8a9b-0c1d2e3f4a5b")
            .as_object()
            .cloned();
        probe
            .as_mut()
            .unwrap()
            .insert("zzz_probe".into(), serde_json::json!(1));
        let said = match server.call(None, &tool.name, probe, at) {
            Err(e) => e.message.to_string(),
            Ok(r) => serde_json::to_string(&r.content).unwrap(),
        };
        let Some(list) = said.split(" takes ").nth(1) else {
            unread.push(tool.name.to_string());
            continue;
        };
        let list = list.split(", not ").next().unwrap_or(list);
        let read: BTreeSet<String> = list
            .split(", ")
            .filter(|k| *k != "no arguments")
            .map(str::to_owned)
            .collect();
        let named: BTreeSet<String> = tool
            .input_schema
            .get("properties")
            .and_then(|p| p.as_object())
            .map(|p| p.keys().cloned().collect())
            .unwrap_or_default();
        if read == named {
            matched += 1;
        } else {
            mismatched.push(format!(
                "{}: reads {read:?}, the schema names {named:?}",
                tool.name
            ));
        }
    }
    let probed: BTreeSet<String> = server.tools().iter().map(|t| t.name.to_string()).collect();
    let elsewhere: Vec<&str> = TABLE
        .iter()
        .map(|r| r.name)
        .filter(|n| !probed.contains(*n))
        .collect();
    println!(
        "{} table rows are not listed tools: {elsewhere:?}",
        elsewhere.len()
    );
    println!("{matched} tools read exactly the arguments their schema names");
    assert!(mismatched.is_empty(), "{mismatched:#?}");
    assert!(
        matched >= 60,
        "only {matched} tools matched; unread: {unread:?}"
    );
    assert_eq!(
        unread,
        Vec::<String>::new(),
        "tools whose reader did not answer the probe"
    );
}

#[test]
fn no_tool_that_needs_a_person_is_ever_run_unasked_by_the_gate_818d() {
    use crate::confirm::{outcome, Outcome};
    for row in TABLE.iter().filter(|r| r.person) {
        assert_ne!(
            row.confirmation,
            Confirmation::None,
            "{} needs a person but asks nothing",
            row.name
        );
        for declared in [true, false] {
            match outcome(row.name, true, declared) {
                Outcome::NoQuestionNeeded => {
                    panic!(
                        "{} needs a person and the gate lets it through (declared {declared})",
                        row.name
                    )
                }
                Outcome::Refused(_) => assert!(!declared, "{}", row.name),
                Outcome::Ask => assert!(declared, "{}", row.name),
            }
        }
    }
    for row in TABLE
        .iter()
        .filter(|r| r.confirmation != Confirmation::None)
    {
        assert!(
            matches!(outcome(row.name, true, true), Outcome::Ask),
            "{}",
            row.name
        );
        assert!(
            matches!(outcome(row.name, false, true), Outcome::NoQuestionNeeded),
            "{}",
            row.name
        );
    }
}

#[test]
fn the_after_the_yes_table_of_the_docs_names_exactly_the_tools_that_ask_818d() {
    let docs = include_str!("../../../docs/MCP.md");
    let start = docs
        .find("<!-- after-the-yes:start -->")
        .expect("the table starts");
    let end = docs
        .find("<!-- after-the-yes:end -->")
        .expect("the table ends");
    let table = &docs[start..end];
    let mut named: Vec<String> = Vec::new();
    for line in table.lines().filter(|l| l.starts_with("| `")) {
        let first = line.split('|').nth(1).unwrap_or_default();
        named.extend(first.split('`').skip(1).step_by(2).map(str::to_owned));
    }
    let mut asking: Vec<String> = TABLE
        .iter()
        .filter(|r| r.confirmation != Confirmation::None)
        .map(|r| r.name.to_owned())
        .collect();
    asking.sort();
    named.sort();
    assert_eq!(named, asking);
}

#[test]
fn a_tool_that_asks_and_is_off_is_refused_inside_the_process_too_818e() {
    let home = busfactory_testkit::xdg_temp();
    let project = home.path().join("proj");
    std::fs::create_dir_all(&project).unwrap();
    let server = crate::Server::new(
        Caps::default(),
        project,
        &home.paths,
        Some(home.path().join("home")),
        busfactory_core::Redactor::new(),
    )
    .unwrap();
    for row in TABLE.iter().filter(|r| r.person) {
        let refused = server
            .call(None, row.name, None, std::time::Instant::now())
            .expect_err(row.name);
        assert_eq!(refused.code.0, -32602, "{}", row.name);
    }
}

fn server_with(caps: Caps) -> (crate::Server, busfactory_testkit::Xdg) {
    let home = busfactory_testkit::xdg_temp();
    let project = home.path().join("proj");
    std::fs::create_dir_all(&project).unwrap();
    let server = crate::Server::new(
        caps,
        project,
        &home.paths,
        Some(home.path().join("home")),
        busfactory_core::Redactor::new(),
    )
    .unwrap();
    (server, home)
}

fn audited(home: &busfactory_testkit::Xdg, action: &str, tool: &str) -> usize {
    let dir = home.paths.state.join("logs/mcp");
    std::fs::read_dir(dir)
        .unwrap()
        .flatten()
        .flat_map(|f| {
            std::fs::read_to_string(f.path())
                .unwrap()
                .lines()
                .map(str::to_owned)
                .collect::<Vec<_>>()
        })
        .filter(|l| l.contains(&format!("\"{action}\"")) && l.contains(tool))
        .count()
}

#[test]
fn a_tool_that_asks_and_is_off_never_comes_out_unasked_and_is_audited_818e() {
    let (server, home) = server_with(Caps::default());
    let args = serde_json::json!({ "id": "x", "digest": "y" });
    let gate = server.gate_in_process(None, None, "extension_enable", &args.as_object().cloned());
    assert!(
        matches!(gate, Err(Err(_))),
        "an off tool that asks came out unasked"
    );
    assert_eq!(audited(&home, "confirm/refused", "extension_enable"), 1);
}

#[test]
fn a_call_inside_the_process_to_a_tool_that_asks_is_never_run_unasked_818e() {
    let mut caps = Caps::default();
    caps.allow("tools").unwrap();
    let (server, _home) = server_with(caps);
    let args = serde_json::json!({ "id": "x", "digest": "y" });
    let gate = server.gate_in_process(None, None, "extension_enable", &args.as_object().cloned());
    match gate {
        Err(Ok(result)) => assert_eq!(result.is_error, Some(true)),
        Ok(_) => panic!("a tool that has to be confirmed came out unasked"),
        Err(Err(e)) => panic!("expected the refusal to say it cannot be asked: {e:?}"),
    }
}

#[test]
fn the_list_of_every_tool_is_built_once_and_membership_agrees_with_the_listing_818f() {
    assert!(std::ptr::eq(every_tool().as_ptr(), every_tool().as_ptr()));
    let mut caps = Caps::default();
    for cap in ["write", "run", "driver-new", "tools", "depot-control"] {
        let _ = caps.allow(cap);
    }
    let (server, _home) = server_with(caps);
    let listed: BTreeSet<String> = server
        .tools_for("c")
        .iter()
        .map(|t| t.name.to_string())
        .collect();
    for row in TABLE {
        assert_eq!(
            server.shared.lists("c", row.name),
            listed.contains(row.name),
            "{}",
            row.name
        );
    }
}
