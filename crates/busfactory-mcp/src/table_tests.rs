use std::collections::BTreeSet;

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
    assert_eq!(listed.len(), 28);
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
