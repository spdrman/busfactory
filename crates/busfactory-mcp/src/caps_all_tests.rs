use std::collections::BTreeSet;

use busfactory_core::mcp_caps::ALL;
use busfactory_core::mcp_tools::{Needs, TABLE};

use crate::{every_tool, Caps};

const OPEN_BY_DESIGN: [&str; 4] = [
    "capability_allow",
    "capability_deny",
    "depot_submit",
    "depot_fetch_parcel",
];

fn documented_tools() -> BTreeSet<String> {
    include_str!("../../../docs/MCP.md")
        .split('`')
        .skip(1)
        .step_by(2)
        .filter_map(|span| span.split([' ', '{']).next())
        .map(str::to_owned)
        .collect()
}

#[test]
fn every_tool_names_a_capability_in_all_or_is_a_documented_read_tool() {
    let documented = documented_tools();
    let tools = every_tool();
    let mut wrong = Vec::new();
    for row in &TABLE {
        match row.needs {
            Needs::Cap(cap) | Needs::Session(cap) | Needs::DepotCap(cap) | Needs::HostsCap(cap) => {
                if !ALL.contains(&cap) {
                    wrong.push(format!(
                        "{} needs {cap}, which /mcp allow cannot switch on",
                        row.name
                    ));
                }
            }
            Needs::Always | Needs::Changeable | Needs::Depot | Needs::Hosts => {
                let reads = tools
                    .iter()
                    .find(|t| t.name == row.name)
                    .and_then(|t| t.annotations.as_ref())
                    .and_then(|a| a.read_only_hint)
                    == Some(true);
                if !reads && !OPEN_BY_DESIGN.contains(&row.name) {
                    wrong.push(format!(
                        "{} names no capability and is not a read tool",
                        row.name
                    ));
                }
                if !documented.contains(row.name) {
                    wrong.push(format!("{} is not in docs/MCP.md", row.name));
                }
            }
        }
    }
    assert!(wrong.is_empty(), "{wrong:#?}");
}

#[test]
fn the_tools_that_are_open_by_design_are_each_still_a_tool_without_a_capability() {
    for name in OPEN_BY_DESIGN {
        let row = TABLE
            .iter()
            .find(|r| r.name == name)
            .unwrap_or_else(|| panic!("{name} has no row"));
        assert!(
            matches!(
                row.needs,
                Needs::Always | Needs::Changeable | Needs::Depot | Needs::Hosts
            ),
            "{name} names a capability now, so it leaves the list"
        );
    }
}

#[test]
fn every_capability_the_keyboard_can_switch_on_is_one_the_server_allows() {
    for cap in ALL {
        let mut caps = Caps::default();
        caps.allow(cap).unwrap_or_else(|e| panic!("{cap}: {e}"));
        assert!(caps.on(cap), "{cap}");
    }
}

#[test]
fn every_capability_the_server_allows_is_one_the_keyboard_can_switch_on() {
    let rows: BTreeSet<&str> = TABLE
        .iter()
        .filter_map(|r| match r.needs {
            Needs::Cap(c) | Needs::Session(c) | Needs::DepotCap(c) | Needs::HostsCap(c) => Some(c),
            _ => None,
        })
        .collect();
    let unlisted: Vec<&&str> = rows.iter().filter(|c| !ALL.contains(*c)).collect();
    assert!(unlisted.is_empty(), "{unlisted:?}");
}
