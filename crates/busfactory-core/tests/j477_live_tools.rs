//! #477 (J7): tools added to a running session, and driver and route files read again when they
//! change. Every test is named with the issue number.

mod common;

use std::sync::atomic::{AtomicBool, Ordering};

use busfactory_core::driver::discover::discover;
use busfactory_core::driver::reload_summary;
use busfactory_core::live_tools::LiveTools;
use busfactory_core::route::compile::capability_problems;
use busfactory_core::route::{self, Route};
use busfactory_core::state::value::{as_str, get};
use busfactory_core::tools::{Bash, ToolRegistry};
use busfactory_core::*;
use serde_json::json;
use tokio::sync::mpsc;
use tokio_util::sync::CancellationToken;

fn cx(cwd: &std::path::Path) -> ToolCx {
    ToolCx {
        shift: ShiftId::new(),
        cwd: cwd.to_path_buf(),
        cancel: CancellationToken::new(),
        limits: ToolLimits::default(),
        tx: mpsc::channel(1).0,
        memory: None,
    }
}

fn explore() -> DriverDef {
    let dir = tempfile::tempdir().unwrap();
    let name: DriverName = "explore".parse().unwrap();
    discover(None, dir.path(), None, &[], &[])
        .unwrap()
        .drivers
        .swap_remove(&name)
        .unwrap()
}

/// What a shift of `def` is allowed, with the live tools merged the way the shift loop does at its start.
fn eff(def: &DriverDef, live: &LiveTools) -> EffectiveTools {
    let mut eff = effective_tools(def, def.role, 1, false, 3);
    eff.allow.extend(live.allow_for(def.name.as_str()));
    eff
}

fn executor(live: &std::sync::Arc<LiveTools>) -> ToolExecutor {
    let bash = std::sync::Arc::new(Bash::new(5, vec![], vec![], ".".into(), "s".into()));
    let gate = Gate {
        tty: true,
        live: live.clone(),
        ..Gate::default()
    };
    ToolExecutor::with_gate(ToolRegistry::standard(bash), gate).unwrap()
}

async fn run_echo(
    ex: &ToolExecutor,
    eff: &EffectiveTools,
    mode: PermissionMode,
    answer: Decision,
    asked: &AtomicBool,
) -> Result<ToolOutput, ToolError> {
    let dir = tempfile::tempdir().unwrap();
    ex.call_gated(
        eff,
        &cx(dir.path()),
        mode,
        "bash",
        json!({"command": "echo j477"}),
        |_| async {
            asked.store(true, Ordering::SeqCst);
            answer
        },
    )
    .await
}

#[tokio::test]
async fn j477_a_tool_added_with_tool_add_is_usable_by_the_next_shift() {
    let live = std::sync::Arc::new(LiveTools::default());
    let ex = executor(&live);
    let def = explore();
    let asked = AtomicBool::new(false);
    // Before: explore has no bash, so the call never reaches the tool.
    let before = run_echo(
        &ex,
        &eff(&def, &live),
        PermissionMode::Default,
        Decision::Allow,
        &asked,
    )
    .await;
    assert!(
        matches!(before, Err(ToolError::Denied { .. })),
        "{before:?}"
    );
    // The keyboard adds it, with no restart: the next shift's tool list has it.
    live.run_line("add echo", None).unwrap();
    let after = run_echo(
        &ex,
        &eff(&def, &live),
        PermissionMode::Default,
        Decision::Allow,
        &asked,
    )
    .await;
    assert!(after.unwrap().content.contains("j477"));
    // A keyboard tool is approved, so it did not ask.
    assert!(!asked.load(Ordering::SeqCst));
}

#[tokio::test]
async fn j477_a_removed_tool_is_gone_from_the_next_shift() {
    let live = std::sync::Arc::new(LiveTools::default());
    let ex = executor(&live);
    let def = explore();
    live.run_line("add echo", None).unwrap();
    live.run_line("remove echo", None).unwrap();
    let asked = AtomicBool::new(false);
    let r = run_echo(
        &ex,
        &eff(&def, &live),
        PermissionMode::Default,
        Decision::Allow,
        &asked,
    )
    .await;
    assert!(matches!(r, Err(ToolError::Denied { .. })), "{r:?}");
    assert!(live.list().is_empty());
}

#[tokio::test]
async fn j477_a_tool_added_over_mcp_asks_even_in_bypass_until_the_keyboard_allows_it() {
    let live = std::sync::Arc::new(LiveTools::default());
    let ex = executor(&live);
    let def = explore();
    live.run_line("add echo", Some("claude-code")).unwrap();
    assert!(!live.list()[0].approved);
    assert_eq!(live.list()[0].via.as_deref(), Some("claude-code"));
    // The client cannot approve its own tool.
    let refused = live.apply(
        &json!({"action": "allow", "pattern": "bash(echo *)"}),
        Some("claude-code"),
    );
    assert!(refused.unwrap_err().contains("keyboard"));

    let asked = AtomicBool::new(false);
    let denied = run_echo(
        &ex,
        &eff(&def, &live),
        PermissionMode::Bypass,
        Decision::Deny,
        &asked,
    )
    .await;
    assert!(
        asked.load(Ordering::SeqCst),
        "bypass must still ask for a tool a client added"
    );
    assert!(
        matches!(denied, Err(ToolError::Denied { .. })),
        "{denied:?}"
    );
    // No prompt can be answered, so the call does not run (dontask refuses it).
    let dont = run_echo(
        &ex,
        &eff(&def, &live),
        PermissionMode::DontAsk,
        Decision::Allow,
        &AtomicBool::new(false),
    )
    .await;
    assert!(matches!(dont, Err(ToolError::Denied { .. })), "{dont:?}");

    // The keyboard allows it, and the same call runs without asking.
    live.run_line("allow echo", None).unwrap();
    let asked = AtomicBool::new(false);
    let ok = run_echo(
        &ex,
        &eff(&def, &live),
        PermissionMode::Default,
        Decision::Deny,
        &asked,
    )
    .await;
    assert!(ok.unwrap().content.contains("j477"));
    assert!(!asked.load(Ordering::SeqCst));
}

#[tokio::test]
async fn j477_answering_allow_for_the_session_at_the_prompt_approves_the_held_tool() {
    let live = std::sync::Arc::new(LiveTools::default());
    let ex = executor(&live);
    let def = explore();
    live.run_line("add echo", Some("c")).unwrap();
    let asked = AtomicBool::new(false);
    run_echo(
        &ex,
        &eff(&def, &live),
        PermissionMode::Default,
        Decision::AllowSession,
        &asked,
    )
    .await
    .unwrap();
    assert!(asked.load(Ordering::SeqCst));
    assert!(live.list()[0].approved);
}

#[test]
fn j477_a_tool_goes_to_named_drivers_or_to_all() {
    let live = LiveTools::default();
    live.run_line("add tea --drivers explore,plan", None)
        .unwrap();
    live.run_line("add jq", None).unwrap();
    let names = |a: &str| {
        live.allow_for(a)
            .iter()
            .map(|p| p.to_string())
            .collect::<Vec<_>>()
    };
    assert_eq!(names("explore"), ["bash(tea *)", "bash(jq *)"]);
    assert_eq!(names("lead"), ["bash(jq *)"]);
    let listed = live.apply(&json!({"action": "list"}), None).unwrap();
    assert_eq!(listed["tools"][0]["pattern"], "bash(tea *)");
    assert_eq!(listed["tools"][0]["drivers"], json!(["explore", "plan"]));
}

#[test]
fn j477_a_pattern_and_a_description_can_be_quoted_and_a_pattern_must_name_a_program() {
    let live = LiveTools::default();
    live.run_line("add \"bash(tea issues *)\" --desc \"gitea cli\"", None)
        .unwrap();
    let t = &live.list()[0];
    assert_eq!(
        (t.pattern.to_string().as_str(), t.description.as_str()),
        ("bash(tea issues *)", "gitea cli")
    );
    for bad in [
        "",
        "bash(*)",
        "bash(* tea)",
        "sh",
        "bash(sudo *)",
        "bash(env *)",
        "read(src/**)",
        "bash(",
        "tea; rm -rf x",
    ] {
        assert!(
            live.run_line(&format!("add {bad}"), None).is_err(),
            "{bad:?} must be refused"
        );
    }
    assert_eq!(live.list().len(), 1);
}

#[test]
fn j477_a_saved_tool_survives_a_restart_and_a_session_one_does_not() {
    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join("live-tools.toml");
    let live = LiveTools::open(&file).unwrap();
    live.run_line("add tea --save", None).unwrap();
    live.run_line("add glab", None).unwrap();
    let again = LiveTools::open(&file).unwrap();
    let patterns: Vec<_> = again.list().iter().map(|t| t.pattern.to_string()).collect();
    assert_eq!(patterns, ["bash(tea *)"]);
    assert!(again.list()[0].saved && again.list()[0].approved);
    // Removing it from the session removes it from the file too.
    live.run_line("remove tea", None).unwrap();
    assert!(LiveTools::open(&file).unwrap().list().is_empty());
}

#[test]
fn j477_a_saved_tool_added_over_mcp_comes_back_unapproved() {
    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join("live-tools.toml");
    LiveTools::open(&file)
        .unwrap()
        .run_line("add tea --save", Some("claude-code"))
        .unwrap();
    let back = LiveTools::open(&file).unwrap().list();
    assert_eq!(
        (back[0].approved, back[0].via.as_deref()),
        (false, Some("claude-code"))
    );
}

#[test]
fn j477_a_step_that_requires_a_capability_a_live_tool_grants_validates() {
    let dir = tempfile::tempdir().unwrap();
    let drivers = discover(None, dir.path(), None, &[], &[]).unwrap().drivers;
    let text = "[[stop]]\ndriver = \"explore\"\nrequires = [\"shell\"]\nprompt = \"p {{input}}\"\n";
    let wf = Route::parse("t", text).unwrap();
    assert_eq!(
        capability_problems(&wf, &drivers, &LiveTools::default()).len(),
        1
    );

    let live = LiveTools::default();
    assert_eq!(capability_problems(&wf, &drivers, &live).len(), 1);
    live.run_line("add tea --drivers plan", None).unwrap();
    assert_eq!(
        capability_problems(&wf, &drivers, &live).len(),
        1,
        "a tool for another driver grants nothing here"
    );
    live.run_line("add glab --drivers explore", None).unwrap();
    assert!(capability_problems(&wf, &drivers, &live).is_empty());

    let net =
        "[[stop]]\ndriver = \"explore\"\nrequires = [\"network\"]\nprompt = \"p {{input}}\"\n";
    let wf = Route::parse("t", net).unwrap();
    assert_eq!(capability_problems(&wf, &drivers, &live).len(), 1);
    live.run_line("add curl --drivers explore --grants network", None)
        .unwrap();
    assert!(capability_problems(&wf, &drivers, &live).is_empty());
}

#[test]
fn j477_an_edited_driver_file_is_picked_up_and_named_in_what_was_reloaded() {
    let home = tempfile::tempdir().unwrap();
    let drivers = home.path().join("drivers");
    std::fs::create_dir_all(&drivers).unwrap();
    let file = drivers.join("scribe.md");
    std::fs::write(
        &file,
        "---\nname: scribe\ndescription: first\n---\nWrite.\n",
    )
    .unwrap();
    let load = || {
        discover(None, home.path(), Some(&drivers), &[], &[])
            .unwrap()
            .drivers
            .into_values()
            .collect::<Vec<_>>()
    };
    let before = load();
    std::fs::write(
        &file,
        "---\nname: scribe\ndescription: second\n---\nWrite more.\n",
    )
    .unwrap();
    std::fs::write(
        drivers.join("editor.md"),
        "---\nname: editor\ndescription: e\n---\nEdit.\n",
    )
    .unwrap();
    let after = load();
    let said = reload_summary(&before, &after);
    assert_eq!(said, ["added editor", "changed scribe"]);
    assert!(reload_summary(&after, &after).is_empty());
    std::fs::remove_file(drivers.join("editor.md")).unwrap();
    assert_eq!(reload_summary(&after, &load()), ["removed editor"]);
}

#[test]
fn j477_an_edited_route_file_is_picked_up_by_the_next_listing() {
    let home = tempfile::tempdir().unwrap();
    let (project, config) = (home.path().join("proj"), home.path().join("cfg"));
    let dir = route::dirs(&project, Some(&config)).remove(0);
    std::fs::create_dir_all(&dir).unwrap();
    let stop = "[[stop]]\ndriver = \"explore\"\nprompt = \"p {{input}}\"\n";
    std::fs::write(dir.join("w.toml"), format!("description = \"one\"\n{stop}")).unwrap();
    let described = || {
        route::list(&route::dirs(&project, Some(&config)))
            .remove(0)
            .parsed
            .unwrap()
            .description
    };
    assert_eq!(described(), "one");
    std::fs::write(dir.join("w.toml"), format!("description = \"two\"\n{stop}")).unwrap();
    assert_eq!(described(), "two");
}

#[test]
fn j477_the_session_logs_what_it_reloaded() {
    let mut a = common::app();
    a.step(Msg::Said {
        text: "reloaded drivers: changed scribe".into(),
    })
    .unwrap();
    let rows = a.store.log_rows(50);
    assert!(rows
        .iter()
        .any(|r| get(r, "text").and_then(as_str) == Some("reloaded drivers: changed scribe")));
}
