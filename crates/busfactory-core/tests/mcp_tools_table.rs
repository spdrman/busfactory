use busfactory_core::config::Config;
use busfactory_core::driver::def::{parse, DefError};
use busfactory_core::driver::validate::{is_claude_code_tool, tool_is_known, CLAUDE_CODE_TOOLS};
use busfactory_core::mcp::asks_every_time;
use busfactory_core::mcp_caps::ALL;
use busfactory_core::mcp_tools::{
    by_name, of, provides, Confirmation, Cost, LoopGuard, Needs, TABLE,
};
use busfactory_core::{DefSource, Scope};

const RETYPE_ROUTE: [&str; 6] = [
    "route_create",
    "route_update",
    "route_run",
    "journey_resume",
    "attached_route_run",
    "driver_run",
];
const RETYPE_SESSION: [&str; 6] = [
    "attached_journey_resume",
    "attached_journey_cancel",
    "session_send",
    "session_command",
    "session_cancel",
    "session_permission",
];
const RETYPE_EXTENSION: [&str; 5] = [
    "extension_install",
    "extension_update",
    "extension_enable",
    "extension_rollback",
    "extension_remove",
];
const RETYPE_COMMAND: [&str; 18] = [
    "driver_eval",
    "config_edit",
    "route_pack",
    "route_install",
    "route_manifest",
    "route_export",
    "driver_new",
    "driver_import",
    "config_init",
    "project_init",
    "transfer_create",
    "logbook_new",
    "logbook_update",
    "memory_add",
    "memory_index",
    "skill_import",
    "session_prune",
    "extensions_test",
];
const RETYPE_DEPOT: [&str; 12] = [
    "depot_yard_maintain",
    "depot_bus_check_out",
    "depot_guard_update",
    "depot_cache_drop",
    "depot_restart",
    "depot_state_move",
    "depot_config_set",
    "depot_backup_restore",
    "depot_failover",
    "depot_lab_host",
    "depot_disk_probe",
    "depot_setup_apply",
];
const DEPOT_ADMIN: [&str; 12] = [
    "depot_reload",
    "depot_restart",
    "depot_audit",
    "depot_tune",
    "depot_state_move",
    "depot_config_set",
    "depot_backup_status",
    "depot_backup_drill",
    "depot_backup_restore",
    "depot_failover",
    "depot_lab_host",
    "depot_disk_probe",
];
const EVERY_TIME: [&str; 2] = ["route_create", "route_update"];
const COST_CAPPED: [&str; 3] = ["route_run", "journey_resume", "driver_run"];
const LOOP_GUARDED: [&str; 9] = [
    "driver_eval",
    "route_run",
    "journey_resume",
    "attached_route_run",
    "attached_journey_resume",
    "driver_run",
    "session_send",
    "session_command",
    "next_stop",
];

fn needs_today(name: &str) -> Needs {
    let cap = |c: &'static str, names: &[&str]| names.contains(&name).then_some(c);
    if let Some(c) = cap("write", &["route_create", "route_update"])
        .or_else(|| {
            cap(
                "run",
                &[
                    "route_run",
                    "driver_run",
                    "execution_status",
                    "execution_cancel",
                    "journey_resume",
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
                    "extension_list",
                    "extension_enable",
                    "extension_disable",
                    "extension_pin",
                    "extension_unpin",
                    "extension_rollback",
                    "extension_publish",
                ],
            )
        })
    {
        return Needs::Cap(c);
    }
    if name == "saved_session_export" {
        return Needs::Cap("session-transcript");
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
                    "next_stop",
                    "stop_result",
                    "stop_ack",
                    "stop_tool_call",
                ],
            )
        })
        .or_else(|| {
            cap(
                "attach-run",
                &[
                    "attached_route_run",
                    "attached_journey_status",
                    "attached_journey_cancel",
                    "attached_journey_resume",
                ],
            )
        })
        .or_else(|| cap("present", &["session_present", "route_show_in_session"]))
    {
        return Needs::Session(c);
    }
    if ["capability_allow", "capability_deny"].contains(&name) {
        return Needs::Changeable;
    }
    if DEPOT_ADMIN.contains(&name) {
        return Needs::HostsCap("depot-control");
    }
    if name == "depot_report" {
        return Needs::Hosts;
    }
    if [
        "depot_cancel",
        "depot_retry",
        "depot_yard_maintain",
        "depot_bus_check_in",
        "depot_bus_check_out",
        "depot_bus_role",
        "depot_guard_update",
        "depot_cache_drop",
    ]
    .contains(&name)
    {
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
        ("route_pack", "route-pack"),
        ("route_install", "route-install"),
        ("route_diff", "route-diff"),
        ("route_manifest", "route-manifest"),
        ("route_export", "route-export"),
        ("driver_new", "driver-new"),
        ("driver_import", "driver-import"),
        ("config_init", "config-init"),
        ("project_init", "project-init"),
        ("transfer_create", "transfer-create"),
        ("logbook_new", "logbook-new"),
        ("logbook_update", "logbook-update"),
        ("memory_add", "memory-add"),
        ("memory_index", "memory-index"),
        ("skill_import", "skill-import"),
        ("session_prune", "session-prune"),
        ("extensions_test", "extensions-test"),
        ("driver_eval", "driver-eval"),
        ("config_edit", "config-edit"),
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
        let retype = RETYPE_ROUTE.contains(&n)
            || RETYPE_SESSION.contains(&n)
            || RETYPE_COMMAND.contains(&n)
            || RETYPE_DEPOT.contains(&n)
            || RETYPE_EXTENSION.contains(&n);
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
    for n in RETYPE_ROUTE
        .iter()
        .chain(&RETYPE_SESSION)
        .chain(&RETYPE_COMMAND)
        .chain(&RETYPE_DEPOT)
        .chain(&RETYPE_EXTENSION)
        .chain(&COST_CAPPED)
        .chain(&LOOP_GUARDED)
    {
        assert!(by_name(n).is_some(), "{n} has no row");
    }
}

#[test]
fn only_the_two_route_writes_ask_every_time_and_only_through_the_write_server() {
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
    assert!(asks_every_time("mcp:busfactory-write:route_create"));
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

fn driver(field: &str, list: &str) -> String {
    format!("---\nname: a\ndescription: d\n{field}: [{list}]\n---\nBody")
}

#[test]
fn a_plain_name_nobody_provides_is_an_error_that_names_it() {
    for field in ["tools", "disallowed_tools"] {
        let err = tools_of(&driver(field, "read, teleport")).unwrap_err();
        assert!(err.to_string().contains("teleport"), "{err}");
        assert!(err.to_string().contains(field), "{err}");
    }
}

#[test]
fn a_claude_code_name_loads_with_a_warning_in_both_lists_and_a_typo_does_not() {
    for field in ["tools", "disallowed_tools"] {
        let text = driver(field, "TodoWrite, NotebookEdit, WebSearch");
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
        assert!(tools_of(&driver("tools", name)).is_ok(), "{name}");
    }
    assert!(is_claude_code_tool("TodoWrite"));
    assert!(is_claude_code_tool("Agent"));
    assert!(!is_claude_code_tool("teleport"));
    assert!(!tool_is_known("teleport"));
    assert!(tool_is_known("web_fetch") && tool_is_known("mcp:other:x"));
}

#[test]
fn a_busfactory_mcp_pattern_for_a_tool_it_never_has_is_an_error_that_names_it() {
    for bad in [
        "mcp:busfactory:route_runn",
        "mcp:busfactory-write:nothing",
        "mcp:busfactory:zz*",
        "mcp__busfactory__nothing",
    ] {
        let err = tools_of(&driver("tools", &format!("'{bad}'"))).unwrap_err();
        assert!(
            err.to_string().contains("nothing")
                || err.to_string().contains("runn")
                || err.to_string().contains("zz"),
            "{bad}: {err}"
        );
    }
    for good in [
        "mcp:busfactory:route_run",
        "mcp:busfactory-write:route_create",
        "mcp:busfactory:*",
        "mcp:busfactory:route_*",
        "mcp:github:anything_at_all",
        "mcp:*",
        "mcp__github__issue_create",
        "mcp__busfactory",
    ] {
        assert!(
            tools_of(&driver("tools", &format!("'{good}'"))).is_ok(),
            "{good}"
        );
    }
}

#[test]
fn provides_reads_the_table() {
    assert!(provides("route_run"));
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
        "mcp:busfactory:route_run".into(),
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
