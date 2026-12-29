mod common;

use busfactory_rigyard_journal::schema::Digest;
use busfactory_rigyard_verify::bind::bind;
use busfactory_rigyard_verify::bundle::Bundle;
use busfactory_rigyard_verify::facts::Facts;
use busfactory_rigyard_verify::recheck::Verdict;
use common::*;
use uuid::Uuid;

const REPETITIONS: usize = 5;

fn samples(
    judge: &dyn Fn(&Fx, &Bundle, &Facts, Option<&str>) -> Verdict,
) -> Vec<(&'static str, &'static str, &'static str)> {
    let mut seen = Vec::new();
    let mut put = |name: &'static str, expected: &'static str, verdict: Verdict| {
        let got = match verdict {
            Verdict::Holds => "holds",
            Verdict::Rejected(_) => "rejected",
        };
        seen.push((name, expected, got));
    };

    let mut fx = Fx::new();
    let bundle = fx.bound();
    put(
        "fresh",
        "holds",
        judge(&fx, &bundle, &facts(), Some("gate-a")),
    );

    let mut now = facts();
    now.input = Digest::of(b"tree-2");
    put(
        "input_changed_after_exit_zero",
        "rejected",
        judge(&fx, &bundle, &now, Some("gate-a")),
    );

    let mut now = facts();
    now.policy = Digest::of(b"policy-2");
    put(
        "policy_changed",
        "rejected",
        judge(&fx, &bundle, &now, Some("gate-a")),
    );

    let mut now = facts();
    now.toolchain.channel = Some("1.99.2 def456".into());
    put(
        "toolchain_changed",
        "rejected",
        judge(&fx, &bundle, &now, Some("gate-a")),
    );

    let mut now = facts();
    now.clean = false;
    put(
        "worktree_dirty",
        "rejected",
        judge(&fx, &bundle, &now, Some("gate-a")),
    );

    let cut = reseal(bundle.clone(), |b| b.steps.retain(|s| s.name != "lint"));
    put(
        "step_missing",
        "rejected",
        judge(&fx, &cut, &facts(), Some("gate-a")),
    );

    let mut edited = bundle.clone();
    edited.wave = "002-other".into();
    put(
        "bundle_edited",
        "rejected",
        judge(&fx, &edited, &facts(), Some("gate-a")),
    );

    put(
        "not_the_latest_run",
        "rejected",
        judge(&fx, &bundle, &facts(), Some("gate-a-2")),
    );

    let job = bundle
        .steps
        .iter()
        .find(|s| s.name == "tests")
        .unwrap()
        .job_id;
    fx.journal
        .record_intent(job, Uuid::now_v7(), &local_intent())
        .unwrap();
    put(
        "attempt_superseded",
        "rejected",
        judge(&fx, &bundle, &facts(), Some("gate-a")),
    );

    let mut warned = Fx::new();
    let mut run = record();
    run.steps[3] = step("lint", 0, 2);
    let with_warnings = bind(
        &mut warned.journal,
        &run,
        "gate-a",
        &facts(),
        "tester",
        BOUND_AT,
    )
    .unwrap();
    put(
        "warnings_with_exit_zero",
        "rejected",
        judge(&warned, &with_warnings, &facts(), Some("gate-a")),
    );

    let mut red = Fx::new();
    let mut run = record();
    run.steps[2] = step("tests", 101, 0);
    run.exit = Some(1);
    let failed = bind(
        &mut red.journal,
        &run,
        "gate-a",
        &facts(),
        "tester",
        BOUND_AT,
    )
    .unwrap();
    put(
        "step_failed",
        "rejected",
        judge(&red, &failed, &facts(), Some("gate-a")),
    );

    let mut gone = Fx::new();
    let bundle = gone.bound();
    rusqlite::Connection::open(&gone.path)
        .unwrap()
        .execute(
            "DELETE FROM receipts WHERE attempt_id = ?1",
            [bundle
                .steps
                .iter()
                .find(|s| s.name == "notes")
                .unwrap()
                .attempt_id
                .to_string()],
        )
        .unwrap();
    put(
        "receipt_missing",
        "rejected",
        judge(&gone, &bundle, &facts(), Some("gate-a")),
    );

    let mut forged = Fx::new();
    let bundle = forged.bound();
    let other = Digest::of(b"tree-3");
    let sealed = reseal(bundle, |b| b.binding.input = other.clone());
    let mut now = facts();
    now.input = other;
    put(
        "receipt_of_another_input",
        "rejected",
        judge(&forged, &sealed, &now, Some("gate-a")),
    );
    seen
}

#[test]
fn every_gate_result_of_the_pilot_is_judged_by_the_recheck_and_the_stale_ones_are_rejected_867() {
    for rep in 0..REPETITIONS {
        let mut wrong = 0;
        for (name, expected, got) in
            samples(&|fx, bundle, now, latest| fx.check(bundle, now, latest))
        {
            println!("PILOT|gate|cases|{rep}|case:{name}|{expected}:{got}");
            wrong += usize::from(expected != got);
        }
        println!("PILOT|gate|cases|{rep}|unchecked|0");
        assert_eq!(
            wrong, 0,
            "the recheck gave a verdict other than the expected one"
        );
    }
    let blind: usize = samples(&|_, _, _, _| Verdict::Holds)
        .iter()
        .filter(|(_, expected, got)| *expected == "rejected" && *got == "holds")
        .count();
    println!("CONTROL|a recheck that always holds lets {blind} stale or invalid results through");
    assert!(
        blind > 0,
        "the sample set cannot tell a recheck from one that always holds"
    );
    println!("PILOT|control|gate|0|always_holds_caught|1");
}
