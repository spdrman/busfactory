//! #471: a screen command a client sends through `session_command` gets a structured answer read from
//! the session, or a refusal that names the MCP tool that covers it. Nothing opens on the user's
//! screen, so the user's next key is never answering a client's menu.

mod common;

use busfactory_core::remote::{Ask, Remote};
use busfactory_core::state::value::{as_str, get, list, map, s};
use busfactory_core::state::{ACCOUNTS, WORKFLOWS};
use busfactory_graph::Value;
use busfactory_testkit::tui::poke;
use busfactory_tui::{commands, remote, Theme};
use common::*;
use crossterm::event::KeyCode as K;
use serde_json::Value as Json;

fn rig() -> Rig {
    let mut app = session();
    with_agents(&mut app, &["explore", "search"]);
    worker(&mut app, 2, "search", "maps the repo", Some(0.5), "running");
    worker(&mut app, 3, "explore", "read the docs", None, "failed");
    let rows = ["fix", "build", "review", "explore", "resolve-issues"].map(|n| {
        map([
            ("name", s(n)),
            ("scope", s("project")),
            ("description", s(&format!("the {n} workflow"))),
            ("agents", list(vec![s("explore")])),
            ("error", Value::Null),
            ("bundle", Value::Null),
        ])
    });
    poke(&mut app, WORKFLOWS, list(rows.to_vec()));
    poke(
        &mut app,
        ACCOUNTS,
        list(vec![map([
            ("name", s("work")),
            ("provider", s("anthropic")),
            ("label", s("Work")),
            ("default_model", s("opus")),
            ("key_ref", s("keyring:work")),
        ])]),
    );
    Rig::new(app, (120, 40), Theme::recording())
}

fn call(r: &mut Rig, line: &str) -> Result<Json, String> {
    let (tx, mut rx) = tokio::sync::oneshot::channel();
    let event = Remote::Call {
        client: "editor".into(),
        ask: Ask::Command { line: line.into() },
        reply: tx,
    };
    remote::handle(&mut r.app, &mut r.ui, event, false, &mut |app, m| {
        app.step(m)
    })
    .unwrap();
    r.settle();
    rx.try_recv().expect("every call is answered at once")
}

fn tagged_rows(r: &Rig) -> Vec<String> {
    r.app
        .store
        .log_rows(200)
        .iter()
        .filter(|row| get(row, "via").and_then(as_str) == Some("mcp"))
        .filter_map(|row| get(row, "text").and_then(as_str).map(str::to_owned))
        .collect()
}

#[test]
fn j471_workflow_list_answers_with_the_workflows_and_opens_nothing() {
    let mut r = rig();
    r.type_text("half a sentence");
    let out = call(&mut r, "/workflow list").expect("a client may list workflows");
    let names: Vec<&str> = out["workflows"]
        .as_array()
        .unwrap_or_else(|| panic!("no workflows list in {out}"))
        .iter()
        .filter_map(|w| w["name"].as_str())
        .collect();
    assert_eq!(
        names,
        ["fix", "build", "review", "explore", "resolve-issues"],
        "{out}"
    );
    assert_eq!(out["workflows"][0]["agents"][0], "explore", "{out}");
    assert_eq!(modal(&r), None, "no screen opened");
    assert_eq!(
        r.ui.prompt.text, "half a sentence",
        "the user's typing is untouched"
    );
}

#[test]
fn j471_workflow_show_answers_one_workflow_and_names_the_one_that_is_missing() {
    let mut r = rig();
    let out = call(&mut r, "/workflow show resolve-issues").expect("show answers");
    assert_eq!(out["workflow"]["name"], "resolve-issues", "{out}");
    assert_eq!(
        out["workflow"]["description"], "the resolve-issues workflow",
        "{out}"
    );
    assert_eq!(modal(&r), None);
    let why = call(&mut r, "/workflow show nope").unwrap_err();
    assert!(why.contains("no workflow named nope"), "{why}");
    assert_eq!(modal(&r), None);
}

#[test]
fn j471_agents_and_accounts_answer_without_a_key_or_a_screen() {
    let mut r = rig();
    let agents = call(&mut r, "/agents").expect("agents answers");
    let names: Vec<&str> = agents["agents"]
        .as_array()
        .unwrap_or_else(|| panic!("no agents list in {agents}"))
        .iter()
        .filter_map(|a| a["name"].as_str())
        .collect();
    assert!(
        names.contains(&"explore") && names.contains(&"search"),
        "{agents}"
    );

    let accounts = call(&mut r, "/accounts").expect("accounts answers");
    let row = &accounts["accounts"][0];
    assert_eq!(row["name"], "work", "{accounts}");
    assert_eq!(row["provider"], "anthropic", "{accounts}");
    assert!(
        !accounts.to_string().contains("keyring"),
        "a key reference is not an answer: {accounts}"
    );
    assert_eq!(modal(&r), None);
}

#[test]
fn j471_model_without_a_reference_lists_the_models_of_the_accounts() {
    let mut r = rig();
    let out = call(&mut r, "/model").expect("model answers");
    assert!(out["accounts"].is_array(), "{out}");
    assert_eq!(out["accounts"][0]["name"], "work", "{out}");
    assert_eq!(modal(&r), None);
}

#[test]
fn j471_log_answers_with_the_transcript_session_transcript_gives() {
    let mut r = rig();
    text_stream(&mut r.app, 1, "I read the failing test first.");
    r.settle();
    let out = call(&mut r, "/log").expect("log answers");
    assert!(
        out["transcript"]
            .as_str()
            .unwrap_or("")
            .contains("I read the failing test first."),
        "{out}"
    );
    assert!(out["log"].is_array(), "{out}");
    assert_eq!(modal(&r), None);
}

#[test]
fn j471_an_answered_command_is_tagged_mcp_in_the_session_log() {
    let mut r = rig();
    assert!(tagged_rows(&r).is_empty());
    for line in ["/workflow list", "/agents", "/accounts"] {
        call(&mut r, line).unwrap();
        let rows = tagged_rows(&r);
        assert!(
            rows.iter()
                .any(|t| t.contains("editor") && t.contains(line)),
            "{line}: {rows:?}"
        );
    }
}

#[test]
fn j471_an_answer_needs_no_idle_user() {
    let mut r = rig();
    r.type_text("do it");
    call(&mut r, "/agents").expect("typing does not block a read");
    r.key(K::Enter);
    assert_eq!(r.ui.prompt.text, "", "the user's own line still goes");
}

#[test]
fn j471_a_refusal_names_the_tool_that_covers_the_command() {
    let mut r = rig();
    for (line, tool) in [
        ("/workflow save one", "workflow_create"),
        ("/depot", "depot_list"),
        ("/runs", "runs_list"),
        ("/tool list", "tool_add"),
        ("/sessions", "no MCP tool covers"),
        ("/cancel", "session_cancel"),
        ("/clear", "no MCP tool covers"),
        ("/quit", "no MCP tool covers"),
        ("/login", "no MCP tool covers"),
    ] {
        let why = call(&mut r, line).unwrap_err();
        assert!(why.contains("keyboard"), "{line}: {why}");
        assert!(why.contains(tool), "{line} should name {tool}: {why}");
    }
}

/// Every command on the slash line is in one of two buckets: a client can run it, or it is
/// refused and the refusal names the MCP tool that covers it (or says that none does yet).
#[test]
fn j471_every_slash_command_is_runnable_or_refused_with_a_tool() {
    // (name, a line that exercises it, the text its refusal must carry; "" means it runs)
    let table: &[(&str, &str, &str)] = &[
        ("fork", "/fork look at the cache", ""),
        ("delegate", "/delegate explore find the call sites", ""),
        ("compact", "/compact", ""),
        ("clear", "/clear", "no MCP tool covers"),
        ("handoff", "/handoff", "handoff_create"),
        ("ledger", "/ledger notes a line", "ledger_update"),
        ("model", "/model", ""),
        ("advisor", "/advisor off", ""),
        ("router", "/router off", ""),
        ("workflow", "/workflow list", ""),
        ("runs", "/runs", "runs_list"),
        ("sessions", "/sessions", "no MCP tool covers"),
        ("tap", "/tap abc", "no MCP tool covers"),
        ("depot", "/depot", "depot_list"),
        ("telemetry", "/telemetry", "no MCP tool covers"),
        ("agents", "/agents", ""),
        ("accounts", "/accounts", ""),
        ("login", "/login", "no MCP tool covers"),
        ("logout", "/logout work", "no MCP tool covers"),
        ("help", "/help", ""),
        ("fix", "/fix the login bug", ""),
        ("build", "/build the parser", ""),
        ("review", "/review @search", ""),
        ("explore", "/explore the repo", ""),
        ("quit", "/quit", "no MCP tool covers"),
        ("exit", "/exit", "no MCP tool covers"),
        ("q", "/q", "no MCP tool covers"),
        ("cancel", "/cancel", "session_cancel"),
        ("mcp", "/mcp status", "capability_list"),
        ("tool", "/tool list", "tool_add"),
        ("resume", "/resume @explore go on", ""),
        ("status", "/status", ""),
        ("cost", "/cost", ""),
        ("log", "/log", ""),
        ("retry", "/retry @explore", ""),
        ("message", "/message @search hello", ""),
        ("background", "/background @search", ""),
    ];
    let listed: Vec<String> = commands::help_lines()
        .iter()
        .map(|(l, _)| {
            l.split_whitespace()
                .next()
                .unwrap_or("")
                .trim_start_matches('/')
                .to_owned()
        })
        .collect();
    let covered: Vec<&str> = table.iter().map(|t| t.0).collect();
    for name in &listed {
        assert!(
            covered.contains(&name.as_str()),
            "/{name} is on the slash line but in neither bucket"
        );
    }
    let mut wrong = Vec::new();
    for (name, line, refusal) in table {
        let mut r = rig();
        match (call(&mut r, line), refusal.is_empty()) {
            (Ok(_), true) => {}
            (Err(why), false) if why.contains(refusal) && why.contains("keyboard") => {}
            (got, _) => wrong.push(format!("/{name} ({line}): wanted {refusal:?}, got {got:?}")),
        }
        if modal(&r)
            .is_some_and(|m| !["help", "cost"].contains(&m.as_str()) && !m.starts_with("status"))
        {
            wrong.push(format!("/{name} left screen {:?} open", modal(&r)));
        }
    }
    assert!(wrong.is_empty(), "{}", wrong.join("\n"));
}
