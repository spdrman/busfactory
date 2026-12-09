//! #470 (J1): every `busfactory` command has a row in the coverage map of docs/MCP.md.
//! The test walks `--help` of the built binary recursively, so a new subcommand cannot ship
//! without a decision: an MCP tool, a reason it is left out, or the issue that will fill it.

use std::collections::BTreeSet;
use std::process::Command;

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
    assert!(out.status.success(), "{path:?} --help: {}", String::from_utf8_lossy(&out.stderr));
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

/// Every command with no visible subcommand of its own, as "agent list".
fn leaves(path: &mut Vec<String>, found: &mut BTreeSet<String>) {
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

/// The rows of the "Coverage map" table: (command, tool, capability, reason, planned).
fn rows() -> Vec<[String; 5]> {
    let md = std::fs::read_to_string(concat!(env!("CARGO_MANIFEST_DIR"), "/../../docs/MCP.md")).unwrap();
    let section = md
        .split("\n## ")
        .find(|s| s.starts_with("Coverage map"))
        .expect("docs/MCP.md has no \"## Coverage map\" section (#470)");
    section
        .lines()
        .filter(|l| l.starts_with("| `"))
        .map(|l| {
            let c: Vec<String> = l.trim().trim_matches('|').split('|').map(|c| c.trim().to_string()).collect();
            assert_eq!(c.len(), 5, "coverage row needs 5 cells: {l}");
            [c[0].trim_matches('`').to_string(), c[1].clone(), c[2].clone(), c[3].clone(), c[4].clone()]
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
    assert!(missing.is_empty(), "commands with no row in docs/MCP.md, Coverage map (#470): {missing:?}");
}

#[test]
fn j470_no_row_names_a_command_that_does_not_exist() {
    let mut found = BTreeSet::new();
    leaves(&mut Vec::new(), &mut found);
    let stale: Vec<_> = rows().into_iter().map(|r| r[0].clone()).filter(|c| !found.contains(c)).collect();
    assert!(stale.is_empty(), "rows for commands busfactory no longer has: {stale:?}");
}

#[test]
fn j470_every_row_has_exactly_one_decision() {
    let rows = rows();
    assert!(!rows.is_empty(), "the Coverage map has no rows");
    for [cmd, tool, cap, reason, planned] in &rows {
        let given = [tool, reason, planned].iter().filter(|c| c.as_str() != "-").count();
        assert_eq!(given, 1, "`{cmd}` needs one of tool, left-out reason or planned issue");
        assert_eq!(tool != "-", cap != "-", "`{cmd}`: a tool names its capability (`default` for read-only), and only a tool does");
        assert!(planned == "-" || (planned.starts_with('#') && planned[1..].chars().all(|c| c.is_ascii_digit())), "`{cmd}`: planned is an issue like #472");
    }
}

#[test]
fn j470_the_other_j_tasks_link_to_their_rows() {
    let planned: BTreeSet<String> = rows().into_iter().map(|r| r[4].clone()).collect();
    // #473 is done: its rows are tools, or left out with a reason.
    for issue in ["#472", "#477", "#478"] {
        assert!(planned.contains(issue), "no row is planned in {issue}");
    }
}
