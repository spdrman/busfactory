//! #470 (J1): every `busfactory` command has a row in the coverage map of docs/MCP.md.
//! The test walks `--help` of the built binary recursively, so a new subcommand cannot ship
//! without a decision: an MCP tool, a reason it is left out, or the issue that will fill it.

mod common;

use std::collections::BTreeSet;
use std::process::Command;

use common::mcp_client::McpClient;

fn help(path: &[String]) -> String {
    let home = busfactory_testkit::xdg_temp();
    let out = Command::new(env!("CARGO_BIN_EXE_busfactory"))
        .args(path)
        .arg("--help")
        .env("HOME", home.path())
        .env("XDG_CONFIG_HOME", home.path().join("config"))
        .env("XDG_DATA_HOME", home.path().join("data"))
        .env("XDG_STATE_HOME", home.path().join("state"))
        .env("XDG_CACHE_HOME", home.path().join("cache"))
        .output()
        .expect("run busfactory");
    assert!(
        out.status.success(),
        "{path:?} --help: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    String::from_utf8(out.stdout).unwrap()
}

/// The names under "Commands:" (two-space indent; wrapped description lines are indented deeper).
fn children(help: &str) -> Vec<String> {
    help.lines()
        .skip_while(|l| *l != "Commands:")
        .skip(1)
        .take_while(|l| !l.is_empty())
        .filter(|l| l.starts_with("  ") && !l.starts_with("   "))
        .map(|l| l.split_whitespace().next().unwrap().to_string())
        .filter(|n| n != "help")
        .collect()
}

/// Every command with no visible subcommand of its own, as "driver list".
fn leaves(path: &mut Vec<String>, found: &mut BTreeSet<String>) {
    if path.as_slice() == ["depot"] {
        found.insert(path.join(" "));
        return;
    }
    let kids = children(&help(path));
    if kids.is_empty() {
        found.insert(path.join(" "));
    }
    for k in kids {
        path.push(k);
        leaves(path, found);
        path.pop();
    }
}

/// The "Coverage map" section of docs/MCP.md.
fn section() -> String {
    let md =
        std::fs::read_to_string(concat!(env!("CARGO_MANIFEST_DIR"), "/../../docs/MCP.md")).unwrap();
    md.split("\n## ")
        .find(|s| s.starts_with("Coverage map"))
        .expect("docs/MCP.md has no \"## Coverage map\" section (#470)")
        .to_string()
}

/// The tools the server lists when every `--allow` value is on (the fleet behind `--depot` needs a
/// config with a token, so its tools are not in this list).
fn listed_tools() -> BTreeSet<String> {
    let home = busfactory_testkit::xdg_temp();
    let args: Vec<&str> = [
        "write",
        "gates",
        "run",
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
        "route-pack",
        "route-install",
        "route-diff",
        "route-manifest",
        "route-export",
        "driver-new",
        "driver-import",
        "config-init",
        "project-init",
        "transfer-create",
        "logbook-new",
        "logbook-update",
        "memory-add",
        "memory-index",
        "skill-import",
        "session-prune",
        "extensions-test",
        "driver-eval",
        "config-edit",
        "tools",
    ]
    .iter()
    .flat_map(|a| ["--allow", *a])
    .collect();
    let mut client = McpClient::v2025_11_25(home.path(), &args);
    let names = client
        .list_tools()
        .iter()
        .map(|t| t["name"].as_str().unwrap().to_string())
        .collect();
    client.finish();
    names
}

/// The tools of the second table, the ones no command stands behind.
fn commandless_tools() -> Vec<String> {
    section()
        .split("\n### ")
        .nth(1)
        .expect("docs/MCP.md, Coverage map has no \"### Tools with no command\" table (#470)")
        .lines()
        .filter(|l| l.starts_with("| `"))
        .map(|l| {
            l.trim()
                .trim_matches('|')
                .split('|')
                .next()
                .unwrap()
                .trim()
                .trim_matches('`')
                .to_string()
        })
        .collect()
}

/// The rows of the "Coverage map" table: (command, tool, capability, reason, planned).
fn rows() -> Vec<[String; 5]> {
    section()
        .lines()
        .take_while(|l| !l.starts_with("### "))
        .filter(|l| l.starts_with("| `"))
        .map(|l| {
            let c: Vec<String> = l
                .trim()
                .trim_matches('|')
                .split('|')
                .map(|c| c.trim().to_string())
                .collect();
            assert_eq!(c.len(), 5, "coverage row needs 5 cells: {l}");
            [
                c[0].trim_matches('`').to_string(),
                c[1].clone(),
                c[2].clone(),
                c[3].clone(),
                c[4].clone(),
            ]
        })
        .collect()
}

#[test]
fn j470_every_command_is_in_the_coverage_map() {
    let mut found = BTreeSet::new();
    leaves(&mut Vec::new(), &mut found);
    assert!(found.len() > 50, "the walk found only {found:?}");
    let listed: BTreeSet<String> = rows().into_iter().map(|r| r[0].clone()).collect();
    let missing: Vec<_> = found.difference(&listed).collect();
    assert!(
        missing.is_empty(),
        "commands with no row in docs/MCP.md, Coverage map (#470): {missing:?}"
    );
}

#[test]
fn j470_no_row_names_a_command_that_does_not_exist() {
    let mut found = BTreeSet::new();
    leaves(&mut Vec::new(), &mut found);
    let stale: Vec<_> = rows()
        .into_iter()
        .map(|r| r[0].clone())
        .filter(|c| !found.contains(c))
        .collect();
    assert!(
        stale.is_empty(),
        "rows for commands busfactory no longer has: {stale:?}"
    );
}

#[test]
fn j470_every_row_has_exactly_one_decision() {
    let rows = rows();
    assert!(!rows.is_empty(), "the Coverage map has no rows");
    for [cmd, tool, cap, reason, planned] in &rows {
        let given = [tool, reason, planned]
            .iter()
            .filter(|c| c.as_str() != "-")
            .count();
        assert_eq!(
            given, 1,
            "`{cmd}` needs one of tool, left-out reason or planned issue"
        );
        assert_eq!(
            tool != "-",
            cap != "-",
            "`{cmd}`: a tool names its capability (`default` for read-only), and only a tool does"
        );
        assert!(
            planned == "-"
                || (planned.starts_with('#') && planned[1..].chars().all(|c| c.is_ascii_digit())),
            "`{cmd}`: planned is an issue like #472"
        );
    }
}

#[test]
fn j470_every_tool_a_row_names_is_one_the_server_lists() {
    let listed = listed_tools();
    for [cmd, tool, ..] in rows() {
        let named = tool.trim_matches('`');
        assert!(
            tool == "-" || listed.contains(named),
            "`{cmd}` names `{named}`, which the server does not list: {listed:?}"
        );
    }
    let stale: Vec<_> = commandless_tools()
        .into_iter()
        .filter(|t| !listed.contains(t))
        .collect();
    assert!(
        stale.is_empty(),
        "tools in the second table that the server does not list: {stale:?}"
    );
}

#[test]
fn j470_every_tool_the_server_lists_has_a_row() {
    let mut named: BTreeSet<String> = rows()
        .into_iter()
        .map(|r| r[1].trim_matches('`').to_string())
        .collect();
    named.extend(commandless_tools());
    let bare: Vec<_> = listed_tools()
        .into_iter()
        .filter(|t| !named.contains(t))
        .collect();
    assert!(
        bare.is_empty(),
        "tools with no row in docs/MCP.md, Coverage map (#470): {bare:?}"
    );
}

#[test]
fn j470_a_planned_cell_names_an_epic_j_issue() {
    // The issues the section's own text names (the epic's tasks) are the ones a row may plan for.
    let section = section();
    let intro = section.split("\n|").next().unwrap();
    let epic: BTreeSet<String> = intro
        .split(|c: char| !(c == '#' || c.is_ascii_digit()))
        .filter(|w| w.len() > 1 && w.starts_with('#') && w[1..].chars().all(|c| c.is_ascii_digit()))
        .map(String::from)
        .collect();
    assert!(
        epic.len() >= 5,
        "the Coverage map text names no epic J issues: {epic:?}"
    );
    for [cmd, .., planned] in rows() {
        assert!(planned == "-" || epic.contains(&planned), "`{cmd}` is planned in {planned}, which the Coverage map text does not name as an epic J issue ({epic:?})");
    }
}
