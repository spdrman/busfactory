//! #313: one run read the way the TUI reads it (`runs::apply`, the text `/runs` shows) and the way
//! the desktop reads it (the bridge's run list and graph) must say the same things.

use std::path::{Path, PathBuf};

use busfactory_bridge::{Bridge, Command, GraphDelta, Reply, Request, RunDto, BRIDGE_SCHEMA};
use busfactory_core::{Msg, RecordedRunsQuery};
use busfactory_tui::runs::apply;
use serde_json::Value;

fn traces() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../../fixtures/claude-code/traces-284")
}

fn tui(query: RecordedRunsQuery) -> String {
    match apply(&query, &traces()).into_iter().next() {
        Some(Msg::RecordedRunsLoaded { text, .. }) => text,
        other => panic!("the TUI showed no text for {query:?}: {other:?}"),
    }
}

fn desktop(bridge: &mut Bridge, command: Command) -> Reply {
    bridge
        .handle(&Request {
            schema_version: BRIDGE_SCHEMA,
            command,
        })
        .unwrap()
}

fn wire(v: impl serde::Serialize) -> String {
    match serde_json::to_value(v).unwrap() {
        Value::String(s) => s,
        other => other.to_string(),
    }
}

fn runs(bridge: &mut Bridge) -> Vec<RunDto> {
    match desktop(bridge, Command::ListRuns) {
        Reply::Runs { runs } => runs,
        other => panic!("{other:?}"),
    }
}

fn graph(bridge: &mut Bridge, run: &str) -> GraphDelta {
    let command = Command::Graph {
        run: run.to_owned(),
        after: None,
        limit: None,
    };
    match desktop(bridge, command) {
        Reply::Graph { delta } => delta,
        other => panic!("{other:?}"),
    }
}

#[test]
fn the_run_list_matches_the_fleet_the_tui_shows_313() {
    let fleet = tui(RecordedRunsQuery::All);
    let listed = runs(&mut Bridge::new(traces()));
    assert!(listed.len() >= 10, "{listed:?}");
    let rows: Vec<Vec<&str>> = fleet
        .lines()
        .skip(1)
        .map(|l| l.split_whitespace().collect())
        .collect();
    for (i, run) in listed.iter().enumerate() {
        // Same runs in the same order, with the same state and the same counts.
        let row = &rows[i];
        assert_eq!(row[0], run.id, "{fleet}");
        assert_eq!(row[1].trim_end_matches('!'), run.state, "{}", run.id);
        assert_eq!(row[2], run.events.to_string(), "{}", run.id);
        assert_eq!(row[3], run.drivers.to_string(), "{}", run.id);
        assert_eq!(row[4], run.tools.to_string(), "{}", run.id);
        let [o, c, i_, u] = run.edges;
        assert_eq!(row[5], format!("{o}/{c}/{i_}/{u}"), "{}", run.id);
        assert_eq!(row[6], run.gaps.to_string(), "{}", run.id);
    }
}

#[test]
fn every_graph_node_and_attempt_reads_the_same_in_the_tui_313() {
    let mut bridge = Bridge::new(traces());
    let mut nodes = 0;
    let mut edges = 0;
    for run in runs(&mut bridge) {
        let text = tui(RecordedRunsQuery::Inspect {
            run: run.id.clone(),
            node: None,
        });
        let delta = graph(&mut bridge, &run.id);
        assert!(!delta.more, "{}: more than one delta", run.id);
        assert!(text.contains(&delta.levels), "{}: the legend", run.id);
        for a in &delta.attempts {
            let status = a.status.as_deref().unwrap_or("no end recorded");
            let line = format!("attempt {} {status}", a.attempt_id);
            assert!(text.contains(&line), "{}: {line}\n{text}", run.id);
        }
        let lines: Vec<&str> = text.lines().collect();
        for n in &delta.nodes {
            nodes += 1;
            let head = format!("driver {} ", n.driver_id);
            let at = lines
                .iter()
                .position(|l| l.trim_start_matches([' ', '|']).starts_with(&head))
                .unwrap_or_else(|| panic!("{}: no {head}in\n{text}", run.id));
            let role = n.role.as_deref().unwrap_or("role unknown");
            let status = n.status.as_deref().unwrap_or("no stop recorded");
            assert!(
                lines[at].contains(&format!("{head}{role}, {status}")),
                "{}: {}",
                run.id,
                lines[at]
            );
            if let Some(level) = n.level {
                edges += 1;
                let edge = lines[at + 1];
                assert!(
                    edge.contains(&format!("edge {} ", wire(level))),
                    "{}: {edge}",
                    run.id
                );
                assert_eq!(
                    edge.contains(" cross-checked ("),
                    n.cross_checked,
                    "{}: {edge}",
                    run.id
                );
                if n.parent.is_none() {
                    assert!(edge.contains(&delta.parent_unavailable), "{edge}");
                }
            }
        }
        assert_eq!(delta.drivers as usize, delta.nodes.len(), "{}", run.id);
    }
    // The fixtures hold delegations, so a bridge that dropped them cannot pass by being empty.
    assert!(nodes > 10 && edges > 3, "{nodes} nodes, {edges} edges");
}
