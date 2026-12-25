use busfactory_core::agent::def::{parse, DefError};
use busfactory_core::agent::validate::{is_claude_code_tool, tool_is_known, CLAUDE_CODE_TOOLS};
use busfactory_core::config::Config;
use busfactory_core::mcp::asks_every_time;
use busfactory_core::mcp_caps::ALL;
use busfactory_core::mcp_tools::{
    by_name, of, provides, Confirmation, Cost, LoopGuard, Needs, TABLE,
};
use busfactory_core::{DefSource, Scope};

const RETYPE_WORKFLOW: [&str; 6] = [
    "workflow_create",
    "workflow_update",
    "workflow_run",
    "workflow_resume",
    "attached_workflow_run",
    "agent_run",
];
const RETYPE_SESSION: [&str; 6] = [
    "attached_workflow_resume",
    "attached_workflow_cancel",
    "session_send",
    "session_command",
    "session_cancel",
    "session_permission",
];
const RETYPE_COMMAND: [&str; 16] = [
    "workflow_pack",
    "workflow_install",
    "workflow_manifest",
    "workflow_export",
    "agent_new",
    "agent_import",
    "config_init",
    "project_init",
    "handoff_create",
    "ledger_new",
    "ledger_update",
    "memory_add",
    "memory_index",
    "skill_import",
    "session_prune",
    "extensions_test",
];
const EVERY_TIME: [&str; 2] = ["workflow_create", "workflow_update"];
const COST_CAPPED: [&str; 3] = ["workflow_run", "workflow_resume", "agent_run"];
const LOOP_GUARDED: [&str; 8] = [
    "workflow_run",
    "workflow_resume",
    "attached_workflow_run",
    "attached_workflow_resume",
    "agent_run",
    "session_send",
    "session_command",
    "next_step",
];

fn needs_today(name: &str) -> Needs {
    let cap = |c: &'static str, names: &[&str]| names.contains(&name).then_some(c);
    if let Some(c) = cap("write", &["workflow_create", "workflow_update"])
        .or_else(|| {
            cap(
                "run",
                &[
                    "workflow_run",
                    "agent_run",
                    "run_status",
                    "run_cancel",
                    "workflow_resume",
                ],
            )
        })
        .or_else(|| {
            cap(
                "tools",
                &[
                    "tool_add",
                    "tool_list",
                    "tool_remove",
                    "extension_search",
                    "extension_install",
                    "extension_verify",
                    "extension_update",
                    "extension_remove",
                ],
            )
        })
    {
        return Needs::Cap(c);
    }
    if let Some(c) = cap("session-list", &["session_list"])
        .or_else(|| cap("session-status", &["session_status"]))
        .or_else(|| cap("session-send", &["session_send"]))
        .or_else(|| cap("session-command", &["session_command"]))
        .or_else(|| cap("session-cancel", &["session_cancel"]))
        .or_else(|| cap("session-transcript", &["session_transcript"]))
        .or_else(|| cap("permission", &["session_permission"]))
        .or_else(|| {
            cap(
                "attach",
                &[
                    "busfactory_attach",
                    "next_step",
                    "step_result",
                    "step_ack",
                    "step_tool_call",
                ],
            )
        })
        .or_else(|| {
            cap(
                "attach-run",
                &[
                    "attached_workflow_run",
                    "attached_workflow_status",
                    "attached_workflow_cancel",
                    "attached_workflow_resume",
                ],
            )
        })
        .or_else(|| cap("present", &["session_present", "workflow_show_in_session"]))
    {
        return Needs::Session(c);
    }
    if ["capability_allow", "capability_deny"].contains(&name) {
        return Needs::Changeable;
    }
    if ["depot_cancel", "depot_retry"].contains(&name) {
        return Needs::DepotCap("depot-control");
    }
    if name == "depot_probe_hosts" {
        return Needs::Hosts;
    }
    if name.starts_with("depot_setup_") {
        return Needs::HostsCap("depot-setup");
    }
    if name.starts_with("depot_") {
        return Needs::Depot;
    }
    let command_caps = [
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
    match command_caps.iter().find(|(t, _)| *t == name) {
        Some((_, c)) => Needs::Cap(c),
        None => Needs::Always,
    }
}

#[test]
fn the_table_is_keyed_by_its_id_and_names_are_unique() {
    for (i, row) in TABLE.iter().enumerate() {
        assert_eq!(row.id as usize, i, "{} is out of place", row.name);
        assert!(std::ptr::eq(of(row.id), row));
        assert!(std::ptr::eq(by_name(row.name).unwrap(), row));
    }
    let mut names: Vec<&str> = TABLE.iter().map(|r| r.name).collect();
    names.sort_unstable();
    names.dedup();
    assert_eq!(names.len(), TABLE.len());
}

#[test]
fn every_capability_a_row_needs_is_a_known_one() {
    for row in TABLE {
        if let Needs::Cap(c) | Needs::Session(c) | Needs::DepotCap(c) | Needs::HostsCap(c) =
            row.needs
        {
            assert!(ALL.contains(&c), "{} needs {c}", row.name);
        }
    }
}

#[test]
fn today_s_gates_are_pinned_for_every_tool() {
    for row in TABLE {
        let n = row.name;
        let retype = RETYPE_WORKFLOW.contains(&n)
            || RETYPE_SESSION.contains(&n)
            || RETYPE_COMMAND.contains(&n);
        let confirmation = match (EVERY_TIME.contains(&n), retype) {
            (true, _) => Confirmation::RetypeEveryTime,
            (false, true) => Confirmation::Retype,
            (false, false) => Confirmation::None,
        };
        assert_eq!(row.confirmation, confirmation, "{n} confirmation");
        assert_eq!(
            row.session_gate,
            RETYPE_SESSION.contains(&n),
            "{n} session gate"
        );
        let cost = if COST_CAPPED.contains(&n) {
            Cost::Capped
        } else {
            Cost::None
        };
        assert_eq!(row.cost, cost, "{n} cost");
        let guard = if LOOP_GUARDED.contains(&n) {
            LoopGuard::Guarded
        } else {
            LoopGuard::None
        };
        assert_eq!(row.loop_guard, guard, "{n} loop guard");
        assert_eq!(row.needs, needs_today(n), "{n} needs");
    }
    for n in RETYPE_WORKFLOW
        .iter()
        .chain(&RETYPE_SESSION)
        .chain(&RETYPE_COMMAND)
        .chain(&COST_CAPPED)
        .chain(&LOOP_GUARDED)
    {
        assert!(by_name(n).is_some(), "{n} has no row");
    }
}

#[test]
fn only_the_two_workflow_writes_ask_every_time_and_only_through_the_write_server() {
    for row in TABLE {
        let expected = EVERY_TIME.contains(&row.name);
        assert_eq!(
            asks_every_time(&format!("mcp__busfactory-write__{}", row.name)),
            expected,
            "{}",
            row.name
        );
        assert!(!asks_every_time(&format!("mcp__busfactory__{}", row.name)));
        assert!(!asks_every_time(row.name));
    }
    assert!(asks_every_time("mcp:busfactory-write:workflow_create"));
}

fn tools_of(text: &str) -> Result<Vec<String>, DefError> {
    let source = DefSource {
        path: None,
        scope: Scope::Project,
    };
    let (def, _) = parse(text, source)?;
    Ok(def
        .tools
        .allow
        .unwrap_or_default()
        .iter()
        .chain(&def.tools.deny)
        .map(|p| p.tool.to_string())
        .collect())
}

fn agent(field: &str, list: &str) -> String {
    format!("---\nname: a\ndescription: d\n{field}: [{list}]\n---\nBody")
}

#[test]
fn a_plain_name_nobody_provides_is_an_error_that_names_it() {
    for field in ["tools", "disallowed_tools"] {
        let err = tools_of(&agent(field, "read, teleport")).unwrap_err();
        assert!(err.to_string().contains("teleport"), "{err}");
        assert!(err.to_string().contains(field), "{err}");
    }
}

#[test]
fn a_claude_code_name_loads_with_a_warning_in_both_lists_and_a_typo_does_not() {
    for field in ["tools", "disallowed_tools"] {
        let text = agent(field, "TodoWrite, NotebookEdit, WebSearch");
        let source = DefSource {
            path: None,
            scope: Scope::Project,
        };
        let (_, warnings) = parse(&text, source).unwrap();
        assert_eq!(warnings.len(), 3, "{warnings:?}");
        assert!(warnings[0].contains("todowrite"), "{warnings:?}");
    }
    for name in CLAUDE_CODE_TOOLS {
        assert!(tool_is_known(name) && is_claude_code_tool(name), "{name}");
        assert!(tools_of(&agent("tools", name)).is_ok(), "{name}");
    }
    assert!(is_claude_code_tool("TodoWrite"));
    assert!(!is_claude_code_tool("teleport"));
    assert!(!tool_is_known("teleport"));
    assert!(tool_is_known("web_fetch") && tool_is_known("mcp:other:x"));
}

#[test]
fn a_busfactory_mcp_pattern_for_a_tool_it_never_has_is_an_error_that_names_it() {
    for bad in [
        "mcp:busfactory:workflow_runn",
        "mcp:busfactory-write:nothing",
        "mcp:busfactory:zz*",
        "mcp__busfactory__nothing",
    ] {
        let err = tools_of(&agent("tools", &format!("'{bad}'"))).unwrap_err();
        assert!(
            err.to_string().contains("nothing")
                || err.to_string().contains("runn")
                || err.to_string().contains("zz"),
            "{bad}: {err}"
        );
    }
    for good in [
        "mcp:busfactory:workflow_run",
        "mcp:busfactory-write:workflow_create",
        "mcp:busfactory:*",
        "mcp:busfactory:workflow_*",
        "mcp:github:anything_at_all",
        "mcp:*",
        "mcp__github__issue_create",
        "mcp__busfactory",
    ] {
        assert!(
            tools_of(&agent("tools", &format!("'{good}'"))).is_ok(),
            "{good}"
        );
    }
}

#[test]
fn provides_reads_the_table() {
    assert!(provides("workflow_run"));
    assert!(provides("depot_*"));
    assert!(!provides("depot_nothing"));
    assert!(!provides("nothing_*"));
}

#[test]
fn config_allow_lists_name_a_tool_nobody_provides() {
    let mut config = Config::default();
    config.tools.allow = vec![
        "bash(git *)".into(),
        "read".into(),
        "mcp:other:thing".into(),
        "mcp:busfactory:workflow_run".into(),
        "teleport".into(),
        "TodoWrite".into(),
        "mcp:busfactory:nope".into(),
    ];
    let problems = config.problems();
    let named: Vec<&str> = problems
        .iter()
        .filter(|(k, _)| k.starts_with("tools.allow"))
        .map(|(_, m)| m.as_str())
        .collect();
    assert_eq!(named.len(), 2, "{problems:?}");
    assert!(named[0].contains("teleport"), "{named:?}");
    assert!(named[1].contains("nope"), "{named:?}");
}
