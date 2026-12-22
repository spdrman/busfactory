use std::time::{Duration, Instant};

use busfactory_core::attach::{About, Accepted, Attachments, Dispatch};

const WITHIN: Duration = Duration::from_secs(60);

fn attached(capacity: Option<usize>, now: Instant) -> Attachments {
    let mut a = Attachments::new(true, false);
    let r = a
        .request_attach(
            "claude-code",
            None,
            &[],
            (Some(4242), Some("/work"), Some("opus-test"), capacity),
            &[],
            None,
            now,
        )
        .unwrap();
    let code = r["code"].as_str().unwrap().to_owned();
    assert!(matches!(
        a.accept(&code, now).unwrap(),
        Accepted::Attached { .. }
    ));
    a
}

fn queue(a: &mut Attachments, run: &str, name: &str, now: Instant) {
    let (reply, _rx) = tokio::sync::oneshot::channel();
    std::mem::forget(_rx);
    a.handle(
        Dispatch::Step {
            name: name.into(),
            prompt: format!("do {name}"),
            within: WITHIN,
            session: None,
            about: Some(About {
                run: run.into(),
                workflow: "review".into(),
                step: name.into(),
            }),
            reply,
        },
        now,
    );
}

#[test]
fn j548_a_lane_with_three_sub_agents_is_in_the_tree() {
    let now = Instant::now();
    let mut a = attached(Some(3), now);
    for name in ["scan", "lint", "types"] {
        queue(&mut a, "run-01A", name, now);
    }
    let tree = a.tree(None);
    let runs = tree.as_array().unwrap();
    assert_eq!(runs.len(), 1);
    assert_eq!(runs[0]["run"], "run-01A");
    assert_eq!(runs[0]["workflow"], "review");
    let lanes = runs[0]["lanes"].as_array().unwrap();
    assert_eq!(lanes.len(), 1);
    assert_eq!(lanes[0]["session"], "claude-code");
    assert_eq!(lanes[0]["model"], "opus-test");
    let subs = lanes[0]["sub_agents"].as_array().unwrap();
    let names: Vec<_> = subs.iter().map(|s| s["step"].as_str().unwrap()).collect();
    assert_eq!(names, ["scan", "lint", "types"]);
    let agents: Vec<_> = subs.iter().map(|s| s["agent"].as_str().unwrap()).collect();
    assert_eq!(agents, ["scan", "lint", "types"]);
    assert!(subs.iter().all(|s| s["state"] == "queued"));
}

#[test]
fn j548_next_step_carries_the_tree_with_the_step_it_hands_out() {
    let now = Instant::now();
    let mut a = attached(Some(3), now);
    for name in ["scan", "lint", "types"] {
        queue(&mut a, "run-01A", name, now);
    }
    let out = a.next_step("claude-code", now).unwrap();
    assert_eq!(out["step"]["name"], "scan");
    assert_eq!(out["step"]["run"], "run-01A");
    assert_eq!(out["step"]["workflow"], "review");
    assert_eq!(out["step"]["lane"], 0);
    assert_eq!(out["step"]["agent"], "scan");
    assert_eq!(out["step"]["model"], "opus-test");
    let subs = out["status"][0]["lanes"][0]["sub_agents"]
        .as_array()
        .unwrap();
    let states: Vec<_> = subs.iter().map(|s| s["state"].as_str().unwrap()).collect();
    assert_eq!(states, ["delivered", "queued", "queued"]);
}

#[test]
fn j548_the_status_answer_and_the_lines_are_the_same_tree() {
    let now = Instant::now();
    let mut a = attached(Some(3), now);
    for name in ["scan", "lint", "types"] {
        queue(&mut a, "run-01A", name, now);
    }
    assert_eq!(a.status()["tree"], a.tree(None));
    let lines = a.tree_lines();
    assert_eq!(lines.len(), 5, "{lines:?}");
    assert!(
        lines[0].contains("run-01A") && lines[0].contains("review"),
        "{lines:?}"
    );
    assert!(lines.iter().all(|l| l.contains("claude-code")), "{lines:?}");
    assert!(
        lines
            .iter()
            .filter(|l| l.contains("agent scan")
                || l.contains("agent lint")
                || l.contains("agent types"))
            .count()
            == 3,
        "{lines:?}"
    );
    assert!(
        lines
            .iter()
            .filter(|l| l.contains("scan") || l.contains("lint") || l.contains("types"))
            .count()
            == 3
    );
}

#[test]
fn j548_steps_without_a_run_are_not_in_the_tree() {
    let now = Instant::now();
    let mut a = attached(None, now);
    a.dispatch(None, "step", "by hand", WITHIN, now).unwrap();
    assert_eq!(a.tree(None).as_array().unwrap().len(), 0);
    assert!(a.tree_lines().is_empty());
}

#[test]
fn j548_a_second_session_is_told_the_lane_the_busfactory_side_shows_for_it() {
    use std::sync::Arc;
    let now = Instant::now();
    let pool = Arc::new(busfactory_core::attach_pool::Shared::new(8));
    let mut a = Attachments::new(true, false);
    a.set_pool(pool);
    for c in ["a", "b"] {
        let asked = a
            .request_attach(
                c,
                None,
                &[],
                (None, Some("/w"), Some("opus-test"), None),
                &[],
                None,
                now,
            )
            .unwrap();
        a.accept(asked["code"].as_str().unwrap(), now).unwrap();
    }
    for (name, session) in [("scan", "a"), ("lint", "b")] {
        let (reply, rx) = tokio::sync::oneshot::channel();
        std::mem::forget(rx);
        a.handle(
            Dispatch::Step {
                name: name.into(),
                prompt: format!("do {name}"),
                within: WITHIN,
                session: Some(session.into()),
                about: Some(About {
                    run: "run-01A".into(),
                    workflow: "review".into(),
                    step: "s".into(),
                }),
                reply,
            },
            now,
        );
    }
    let shown = a.tree(None);
    let lane_of_b = shown[0]["lanes"]
        .as_array()
        .unwrap()
        .iter()
        .find(|l| l["session"] == "b")
        .unwrap()["lane"]
        .clone();
    assert_eq!(lane_of_b, 1, "{shown}");
    let out = a.next_step("b", now).unwrap();
    assert_eq!(out["step"]["name"], "lint");
    assert_eq!(out["step"]["lane"], lane_of_b, "{out}");
    let lanes = out["status"][0]["lanes"].as_array().unwrap();
    assert_eq!(lanes.len(), 1, "a session sees only its own lane: {out}");
    assert_eq!(lanes[0]["session"], "b");
    assert_eq!(lanes[0]["lane"], lane_of_b, "{out}");
}
