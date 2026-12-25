use std::collections::BTreeSet;

use busfactory_core::mcp_caps::ALL;
use busfactory_core::mcp_tools::{by_name, Confirmation, Needs, TABLE};

use crate::{cmd, listing, Caps};

fn everything() -> Caps {
    let mut caps = Caps::default();
    for cap in ALL {
        caps.allow(cap).unwrap();
    }
    caps
}

#[test]
fn every_listed_tool_has_a_row_and_every_row_is_listed() {
    let listed: BTreeSet<String> = listing(&everything(), true, true, true, true)
        .iter()
        .map(|t| t.name.to_string())
        .collect();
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
    assert_eq!(listed.len(), 27);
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
