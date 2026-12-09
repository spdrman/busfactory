//! #315: diagnostics are #293's suggestions with the recorded events behind them, asking for them
//! writes nothing, and a comparison claims nothing about correctness without an evaluation result.

use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime};

use busfactory_bridge::{
    Bridge, Command, ComparisonDto, DiagnosticsDto, Reply, Request, BRIDGE_SCHEMA,
};
use busfactory_trace::{AttemptRef, EventIds, EventKind, Origin, TraceEvent, Visibility};
use serde_json::{json, Value};
use uuid::Uuid;

/// A lead that greps `greps` times, leaves a Bash call open when `stall`, and completes.
fn write_run(root: &Path, name: &str, greps: usize, stall: bool) -> Vec<TraceEvent> {
    let attempt = AttemptRef {
        workflow_run_id: Uuid::from_u128(1),
        attempt_id: Uuid::from_u128(2),
        parent_attempt_id: None,
        provider_extension: "org.busfactory.test".into(),
    };
    let mut ids = EventIds::default();
    let t0 = SystemTime::UNIX_EPOCH + Duration::from_secs(1_800_000_000);
    let mut plan: Vec<(EventKind, Option<String>, Value)> = vec![
        (EventKind::AttemptStarted, None, json!({})),
        (EventKind::AgentStarted, None, json!({ "role": "lead" })),
    ];
    for i in 0..greps {
        let id = Some(format!("g{i}"));
        plan.push((
            EventKind::ToolStarted,
            id.clone(),
            json!({ "tool": "Grep" }),
        ));
        plan.push((EventKind::ToolCompleted, id, json!({})));
    }
    if stall {
        plan.push((
            EventKind::ToolStarted,
            Some("b0".into()),
            json!({ "tool": "Bash" }),
        ));
    }
    plan.push((
        EventKind::AttemptCompleted,
        None,
        json!({ "status": "completed" }),
    ));
    let events: Vec<TraceEvent> = plan
        .into_iter()
        .enumerate()
        .map(|(i, (kind, tool, data))| {
            let at = t0 + Duration::from_secs(i as u64);
            let mut e = TraceEvent::new(
                &attempt,
                ids.next(at, &[name.as_bytes(), &i.to_le_bytes()]),
                kind,
                Origin::CliStream,
                Visibility::Observed,
                at,
                "test/1",
            );
            e.position = i as u64 + 1;
            e.agent_id = Some("lead".into());
            e.native.tool_use_id = tool;
            e.data = data;
            e
        })
        .collect();
    let dir = root.join(name);
    fs::create_dir_all(&dir).unwrap();
    let lines: String = events
        .iter()
        .map(|e| serde_json::to_string(e).unwrap() + "\n")
        .collect();
    fs::write(dir.join("events.jsonl"), lines).unwrap();
    events
}

fn write_result(root: &Path, name: &str, verdict: &str, outcome: &str, run_id: u128) {
    let result = json!({
        "result_version": 1, "suite": "s", "suite_version": 1, "case_id": "c1", "variant": name,
        "workflow_run_ids": [Uuid::from_u128(run_id)],
        "context": { "repository_revision": "abc", "extension_version": "1", "cli_version": null,
                     "concurrent_runs": 1, "cache_note": null },
        "assessor": { "type": "deterministic", "tool": "t", "version": "1" },
        "verdict": verdict,
        "checks": [{ "kind": "unit_tests", "name": "cargo test", "outcome": outcome }],
        "assessments": [],
        "metrics": [{ "name": "permission_denials", "value": 0.0, "unit": "calls",
                      "quality": "derived", "source": "test" }],
        "privacy": "metadata_only",
    });
    fs::write(root.join(name).join("evaluation.json"), result.to_string()).unwrap();
}

fn ask(bridge: &mut Bridge, command: Command) -> Reply {
    bridge
        .handle(&Request {
            schema_version: BRIDGE_SCHEMA,
            command,
        })
        .unwrap()
}

fn diagnose(bridge: &mut Bridge, run: &str) -> DiagnosticsDto {
    match ask(bridge, Command::Diagnose { run: run.into() }) {
        Reply::Diagnostics { diagnostics } => diagnostics,
        other => panic!("{other:?}"),
    }
}

fn compare(bridge: &mut Bridge, a: &str, b: &str) -> ComparisonDto {
    let command = Command::Compare {
        a: a.into(),
        b: b.into(),
    };
    match ask(bridge, command) {
        Reply::Compare { comparison } => comparison,
        other => panic!("{other:?}"),
    }
}

/// Every file under the runs with its bytes.
fn files(root: &Path) -> BTreeMap<PathBuf, Vec<u8>> {
    let mut out = BTreeMap::new();
    for run in fs::read_dir(root).unwrap() {
        for f in fs::read_dir(run.unwrap().path()).unwrap() {
            let p = f.unwrap().path();
            out.insert(p.clone(), fs::read(p).unwrap());
        }
    }
    out
}

#[test]
fn every_diagnostic_links_recorded_events_and_states_its_limits_315() {
    let root = tempfile::tempdir().unwrap();
    let events = write_run(root.path(), "a", 25, true);
    let before = files(root.path());
    let mut bridge = Bridge::new(root.path());
    let d = diagnose(&mut bridge, "a");

    assert_eq!(d.suggestions.len(), 2, "{d:?}");
    for s in &d.suggestions {
        assert!(
            !s.confidence.is_empty() && !s.limitation.is_empty(),
            "{s:?}"
        );
        assert!(!s.evidence.is_empty(), "{s:?}");
        for row in &s.evidence {
            let found = events
                .iter()
                .find(|e| e.event_id.to_string() == row.event.event_id)
                .unwrap_or_else(|| panic!("{row:?} is not in the run"));
            assert_eq!(found.position, row.event.position);
        }
    }
    let searches = d
        .suggestions
        .iter()
        .find(|s| s.title == "Repeated searches")
        .unwrap();
    assert_eq!((searches.evidence.len(), searches.evidence_total), (20, 25));
    assert!(searches.confidence.contains("not shown by them"));
    let stalled = d
        .suggestions
        .iter()
        .find(|s| s.title == "Tool calls that never reported back")
        .unwrap();
    assert_eq!(stalled.evidence_total, 1);
    assert!(
        d.evaluation.contains("No evaluation result"),
        "{}",
        d.evaluation
    );
    assert!(d.note.contains("Nothing is changed or run"), "{}", d.note);
    assert_eq!(files(root.path()), before);

    write_run(root.path(), "clean", 1, false);
    assert!(diagnose(&mut bridge, "clean").suggestions.is_empty());
}

#[test]
fn an_evaluation_result_is_only_taken_for_its_own_run_315() {
    let root = tempfile::tempdir().unwrap();
    write_run(root.path(), "a", 3, false);
    let mut bridge = Bridge::new(root.path());
    write_result(root.path(), "a", "pass", "pass", 1);
    let d = diagnose(&mut bridge, "a");
    assert!(
        d.evaluation.contains("passed its checks"),
        "{}",
        d.evaluation
    );

    write_result(root.path(), "a", "pass", "pass", 99);
    let d = diagnose(&mut bridge, "a");
    assert!(d.evaluation.contains("refused"), "{}", d.evaluation);

    fs::write(root.path().join("a/evaluation.json"), "{").unwrap();
    let d = diagnose(&mut bridge, "a");
    assert!(d.evaluation.contains("refused"), "{}", d.evaluation);
    let c = compare(&mut bridge, "a", "a");
    assert!(c.caveats.iter().any(|x| x.contains("refused")), "{c:?}");
}

#[test]
fn a_comparison_claims_nothing_without_an_evaluation_315() {
    let root = tempfile::tempdir().unwrap();
    write_run(root.path(), "base", 5, false);
    write_run(root.path(), "lean", 1, false);
    let mut bridge = Bridge::new(root.path());

    let c = compare(&mut bridge, "base", "lean");
    assert!(c.claim.contains("No evaluation result"), "{}", c.claim);
    let routing = c.sections.iter().find(|s| s.title == "Routing").unwrap();
    assert!(routing.rows.iter().all(|r| r.a.missing), "{routing:?}");

    write_result(root.path(), "base", "pass", "pass", 1);
    let c = compare(&mut bridge, "base", "lean");
    assert!(c.claim.contains("Only the baseline"), "{}", c.claim);

    // Leaner, but it broke the tests: never offered as a gain.
    write_result(root.path(), "lean", "fail", "fail", 1);
    let c = compare(&mut bridge, "base", "lean");
    assert!(
        c.claim.contains("did not pass") && c.claim.contains("no gain"),
        "{}",
        c.claim
    );

    write_result(root.path(), "lean", "pass", "pass", 1);
    let c = compare(&mut bridge, "base", "lean");
    assert!(c.claim.starts_with("Both runs passed"), "{}", c.claim);
}
