use std::time::{Duration, Instant};

use busfactory_core::attach::{About, Attachments, Dispatch, Reported};
use serde_json::Value;

fn attached(traces: &std::path::Path, now: Instant) -> Attachments {
    let mut a = Attachments::new(true, false).with_traces(Some(traces.to_path_buf()));
    let out = a
        .request_attach(
            "claude-a",
            None,
            &[],
            (None, None, None, None),
            &[],
            None,
            now,
        )
        .unwrap();
    a.accept(out["code"].as_str().unwrap(), now).unwrap();
    a
}

fn run_step(
    a: &mut Attachments,
    run: &str,
    step: &str,
    calls: usize,
    usage: Option<Reported>,
    now: Instant,
) {
    let (reply, rx) = tokio::sync::oneshot::channel();
    std::mem::forget(rx);
    a.handle(
        Dispatch::Step {
            name: "explore".into(),
            prompt: "go".into(),
            within: Duration::from_secs(60),
            session: None,
            about: Some(About {
                run: run.into(),
                workflow: "review".into(),
                step: step.into(),
            }),
            reply,
        },
        now,
    );
    let token = a.steps().last().unwrap().token.clone();
    a.next_step("claude-a", now).unwrap();
    for _ in 0..calls {
        a.tool_call("claude-a", &token, "Read", now).unwrap();
    }
    if let Some(u) = usage {
        a.report_usage("claude-a", &token, &u, now).unwrap();
    }
    a.step_result("claude-a", &token, "done", "ok", now)
        .unwrap();
}

fn sidecar(traces: &std::path::Path, run: &str) -> Value {
    let text = std::fs::read_to_string(traces.join(run).join("attached.json")).unwrap();
    serde_json::from_str(&text).unwrap()
}

#[test]
fn a_finished_attached_step_leaves_its_telemetry_next_to_the_run_for_inspect() {
    let dir = tempfile::tempdir().unwrap();
    let now = Instant::now();
    let mut a = attached(dir.path(), now);
    let usage = Reported {
        input_tokens: Some(7),
        output_tokens: Some(3),
        model: None,
    };
    run_step(&mut a, "run-01A", "look", 2, Some(usage), now);
    let rows = sidecar(dir.path(), "run-01A");
    assert_eq!(rows[0]["step"], "look");
    assert_eq!(rows[0]["state"], "done");
    assert_eq!(
        rows[0]["telemetry"],
        "tool calls 2, tokens 7 in, 3 out, cost not reported"
    );
}

#[test]
fn a_silent_attached_step_is_recorded_as_not_reported() {
    let dir = tempfile::tempdir().unwrap();
    let now = Instant::now();
    let mut a = attached(dir.path(), now);
    run_step(&mut a, "run-01A", "look", 0, None, now);
    let rows = sidecar(dir.path(), "run-01A");
    assert_eq!(
        rows[0]["telemetry"],
        "tool calls not reported, tokens not reported, cost not reported"
    );
}

#[test]
fn steps_of_one_run_share_a_file_and_other_runs_get_their_own() {
    let dir = tempfile::tempdir().unwrap();
    let now = Instant::now();
    let mut a = attached(dir.path(), now);
    run_step(&mut a, "run-01A", "look", 1, None, now);
    run_step(&mut a, "run-01A", "write", 3, None, now);
    run_step(&mut a, "run-02B", "look", 9, None, now);
    assert_eq!(sidecar(dir.path(), "run-01A").as_array().unwrap().len(), 2);
    assert_eq!(sidecar(dir.path(), "run-02B").as_array().unwrap().len(), 1);
}

#[test]
fn a_run_id_that_is_not_a_plain_name_writes_nothing() {
    let dir = tempfile::tempdir().unwrap();
    let now = Instant::now();
    let mut a = attached(dir.path(), now);
    run_step(&mut a, "../escape", "look", 1, None, now);
    assert_eq!(std::fs::read_dir(dir.path()).unwrap().count(), 0);
    assert!(!dir.path().parent().unwrap().join("escape").exists());
}
