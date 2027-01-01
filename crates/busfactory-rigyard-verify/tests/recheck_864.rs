mod common;

use busfactory_rigyard_journal::schema::*;
use busfactory_rigyard_verify::bind::bind;
use busfactory_rigyard_verify::bundle::{Bundle, StepEntry};
use busfactory_rigyard_verify::recheck::{Rejection, Verdict};
use common::*;
use uuid::Uuid;

fn entry<'a>(bundle: &'a Bundle, name: &str) -> &'a StepEntry {
    bundle.steps.iter().find(|s| s.name == name).unwrap()
}

#[test]
fn a_green_run_bound_to_what_is_still_current_holds_864() {
    let mut fx = Fx::new();
    let bundle = fx.bound();
    let verdict = fx.fresh(&bundle);
    matrix("fresh_and_green", &verdict);
    assert_eq!(verdict, Verdict::Holds);
    assert_eq!(bundle.steps.len(), 4);
    let again = Bundle::read(&bundle.to_text().unwrap()).unwrap();
    assert_eq!(again, bundle);
    assert_eq!(fx.fresh(&again), Verdict::Holds);
}

#[test]
fn a_bundle_edited_after_it_was_sealed_is_rejected_864() {
    let mut fx = Fx::new();
    let mut bundle = fx.bound();
    bundle.wave = "002-other".into();
    let verdict = fx.fresh(&bundle);
    matrix("bundle_edited", &verdict);
    assert_eq!(verdict, Verdict::Rejected(vec![Rejection::BundleTampered]));
    let mut unsealed = fx.bound_again();
    unsealed.digest = None;
    assert!(has(&fx.fresh(&unsealed), |r| *r == Rejection::BundleTampered));
}

#[test]
fn exit_zero_never_rescues_a_changed_input_864() {
    let mut fx = Fx::new();
    let bundle = fx.bound();
    for step in &bundle.steps {
        let receipts = fx.journal.receipts(step.attempt_id).unwrap();
        assert_eq!(receipts[0].outcome.class, OutcomeClass::Succeeded);
        assert_eq!(receipts[0].outcome.command_exit_code, Some(0));
    }
    let mut now = facts();
    now.input = Digest::of(b"tree-2");
    let verdict = fx.check(&bundle, &now, Some("gate-a"));
    matrix("input_changed_after_exit_zero", &verdict);
    assert!(has(&verdict, |r| *r == Rejection::InputChanged));
}

#[test]
fn a_receipt_made_for_another_input_is_rejected_even_when_the_bundle_claims_this_one_864() {
    let mut fx = Fx::new();
    let bundle = fx.bound();
    let other = Digest::of(b"tree-2");
    let forged = reseal(bundle, |b| b.binding.input = other.clone());
    let mut now = facts();
    now.input = other;
    let verdict = fx.check(&forged, &now, Some("gate-a"));
    matrix("receipt_of_another_input", &verdict);
    let mismatched = rejected(&verdict)
        .iter()
        .filter(|r| matches!(r, Rejection::ReceiptInputMismatch { .. }))
        .count();
    assert_eq!(mismatched, 4);
    assert!(!has(&verdict, |r| *r == Rejection::InputChanged));
}

#[test]
fn a_changed_gate_policy_is_rejected_864() {
    let mut fx = Fx::new();
    let bundle = fx.bound();
    let mut now = facts();
    now.policy = Digest::of(b"policy-2");
    let verdict = fx.check(&bundle, &now, Some("gate-a"));
    matrix("policy_changed", &verdict);
    assert!(has(&verdict, |r| *r == Rejection::PolicyChanged));
}

#[test]
fn a_changed_step_list_names_what_is_missing_and_what_is_new_864() {
    let mut fx = Fx::new();
    let bundle = fx.bound();
    let mut now = facts();
    now.steps = ["known reds", "notes", "tests", "audit"]
        .map(String::from)
        .to_vec();
    let verdict = fx.check(&bundle, &now, Some("gate-a"));
    matrix("step_list_changed", &verdict);
    assert!(has(&verdict, |r| *r
        == Rejection::StepListChanged {
            missing: vec!["audit".into()],
            extra: vec!["lint".into()],
        }));
}

#[test]
fn a_required_step_without_a_receipt_is_missing_864() {
    let mut fx = Fx::new();
    let bundle = fx.bound();
    let cut = reseal(bundle, |b| b.steps.retain(|s| s.name != "lint"));
    let verdict = fx.fresh(&cut);
    matrix("step_missing", &verdict);
    assert_eq!(
        verdict,
        Verdict::Rejected(vec![Rejection::StepMissing {
            step: "lint".into()
        }])
    );
}

#[test]
fn a_changed_toolchain_is_rejected_864() {
    let mut fx = Fx::new();
    let bundle = fx.bound();
    let mut now = facts();
    now.toolchain.channel = Some("1.99.2 def456".into());
    let verdict = fx.check(&bundle, &now, Some("gate-a"));
    matrix("toolchain_changed", &verdict);
    assert!(has(&verdict, |r| *r == Rejection::ToolchainChanged));
}

#[test]
fn a_step_run_again_supersedes_the_bound_attempt_864() {
    let mut fx = Fx::new();
    let bundle = fx.bound();
    let job = entry(&bundle, "tests").job_id;
    fx.journal
        .record_intent(job, Uuid::now_v7(), &local_intent())
        .unwrap();
    let verdict = fx.fresh(&bundle);
    matrix("attempt_superseded", &verdict);
    assert!(has(&verdict, |r| *r
        == Rejection::AttemptSuperseded {
            step: "tests".into(),
            latest: 2,
        }));
}

#[test]
fn a_later_run_of_the_same_part_beats_the_bound_one_864() {
    let mut fx = Fx::new();
    let bundle = fx.bound();
    let later = fx.check(&bundle, &facts(), Some("gate-a-2"));
    matrix("later_run", &later);
    assert!(has(&later, |r| *r
        == Rejection::NotLatestRun {
            latest: "gate-a-2".into()
        }));
    let unknown = fx.check(&bundle, &facts(), None);
    matrix("latest_run_unknown", &unknown);
    assert!(has(&unknown, |r| matches!(
        r,
        Rejection::NotLatestRun { .. }
    )));
}

#[test]
fn a_green_exit_with_warnings_is_rejected_864() {
    let mut fx = Fx::new();
    let mut run = record();
    run.steps[3] = step("lint", 0, 2);
    let bundle = bind(
        &mut fx.journal,
        &run,
        "gate-a",
        &facts(),
        "tester",
        BOUND_AT,
    )
    .unwrap();
    let verdict = fx.fresh(&bundle);
    matrix("warnings", &verdict);
    assert_eq!(
        verdict,
        Verdict::Rejected(vec![Rejection::StepWarnings {
            step: "lint".into(),
            warnings: 2,
        }])
    );
}

#[test]
fn a_worktree_that_changed_since_the_run_is_rejected_864() {
    let mut fx = Fx::new();
    let bundle = fx.bound();
    let mut now = facts();
    now.clean = false;
    let verdict = fx.check(&bundle, &now, Some("gate-a"));
    matrix("worktree_dirty", &verdict);
    assert!(has(&verdict, |r| *r == Rejection::WorktreeDirty));
}

#[test]
fn a_run_that_ended_dirty_is_rejected_even_when_every_step_passed_864() {
    let mut fx = Fx::new();
    let mut run = record();
    run.dirty = true;
    run.exit = Some(1);
    let bundle = bind(
        &mut fx.journal,
        &run,
        "gate-a",
        &facts(),
        "tester",
        BOUND_AT,
    )
    .unwrap();
    let verdict = fx.fresh(&bundle);
    matrix("run_ended_dirty", &verdict);
    assert!(has(&verdict, |r| *r == Rejection::RunDirty));
    assert!(has(&verdict, |r| matches!(
        r,
        Rejection::RunFailed { exit: Some(1) }
    )));
}

#[test]
fn a_receipt_changed_in_the_store_is_rejected_864() {
    let mut fx = Fx::new();
    let bundle = fx.bound();
    let db = rusqlite::Connection::open(&fx.path).unwrap();
    let changed = db
        .execute(
            "UPDATE receipts SET body = replace(body, '\"command_exit_code\":0', '\"command_exit_code\":7') WHERE attempt_id = ?1",
            [entry(&bundle, "tests").attempt_id.to_string()],
        )
        .unwrap();
    assert_eq!(changed, 1);
    let verdict = fx.fresh(&bundle);
    matrix("receipt_tampered", &verdict);
    assert_eq!(
        verdict,
        Verdict::Rejected(vec![Rejection::ReceiptTampered {
            step: "tests".into()
        }])
    );
}

#[test]
fn a_receipt_that_is_gone_is_rejected_864() {
    let mut fx = Fx::new();
    let bundle = fx.bound();
    let db = rusqlite::Connection::open(&fx.path).unwrap();
    db.execute(
        "DELETE FROM receipts WHERE attempt_id = ?1",
        [entry(&bundle, "notes").attempt_id.to_string()],
    )
    .unwrap();
    let verdict = fx.fresh(&bundle);
    matrix("receipt_missing", &verdict);
    assert!(has(&verdict, |r| *r
        == Rejection::ReceiptMissing {
            step: "notes".into()
        }));
}

#[test]
fn a_failed_step_is_bound_as_it_was_and_rejected_864() {
    let mut fx = Fx::new();
    let mut run = record();
    run.steps[2] = step("tests", 101, 0);
    run.exit = Some(1);
    let bundle = bind(
        &mut fx.journal,
        &run,
        "gate-a",
        &facts(),
        "tester",
        BOUND_AT,
    )
    .unwrap();
    let verdict = fx.fresh(&bundle);
    matrix("step_failed", &verdict);
    assert!(has(&verdict, |r| *r
        == Rejection::StepNotSucceeded {
            step: "tests".into(),
            class: "command_failed".into(),
        }));
    assert!(has(&verdict, |r| matches!(
        r,
        Rejection::RunFailed { exit: Some(1) }
    )));
}

#[test]
fn a_held_attempt_is_not_evidence_and_a_later_revision_voids_the_bound_one_864() {
    let mut fx = Fx::new();
    let bundle = fx.bound();
    let job = manual_job("held-tests");
    let (job_id, attempt_id) = (job.job_id, Uuid::now_v7());
    fx.journal.submit(&job).unwrap();
    fx.journal
        .record_intent(job_id, attempt_id, &local_intent())
        .unwrap();
    fx.journal.confirm_launch(attempt_id, &launch()).unwrap();
    fx.journal.recover(START + 5_000).unwrap();
    let held = StepEntry::from_latest(&fx.journal, attempt_id, "tests", "run tests", 0).unwrap();
    assert_eq!(held.receipt_revision, 1);
    let swapped = reseal(bundle, |b| {
        let at = b.steps.iter().position(|s| s.name == "tests").unwrap();
        b.steps[at] = held;
    });
    let first = fx.fresh(&swapped);
    matrix("step_held_unknown", &first);
    assert!(has(&first, |r| *r
        == Rejection::StepHeld {
            step: "tests".into()
        }));
    assert!(has(&first, |r| *r
        == Rejection::StepNotSucceeded {
            step: "tests".into(),
            class: "unknown".into(),
        }));
    fx.journal
        .resolve(attempt_id, START + 6_000, &succeeded())
        .unwrap();
    let second = fx.fresh(&swapped);
    matrix("receipt_revised", &second);
    assert!(has(&second, |r| *r
        == Rejection::ReceiptRevised {
            step: "tests".into(),
            bound: 1,
            latest: 2,
        }));
}

#[test]
fn a_run_that_has_not_ended_is_not_bound_864() {
    let mut fx = Fx::new();
    let mut run = record();
    run.end = None;
    run.exit = None;
    assert!(bind(
        &mut fx.journal,
        &run,
        "gate-a",
        &facts(),
        "tester",
        BOUND_AT
    )
    .is_err());
    assert_eq!(fx.journal.tally().unwrap().jobs, 0);
}

#[test]
fn a_run_of_another_commit_is_not_bound_864() {
    let mut fx = Fx::new();
    let mut now = facts();
    now.commit = "bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb".into();
    assert!(bind(
        &mut fx.journal,
        &record(),
        "gate-a",
        &now,
        "tester",
        BOUND_AT
    )
    .is_err());
    assert_eq!(fx.journal.tally().unwrap().jobs, 0);
}

#[test]
fn binding_the_same_run_twice_does_not_make_a_second_set_of_receipts_864() {
    let mut fx = Fx::new();
    fx.bound();
    let again = bind(
        &mut fx.journal,
        &record(),
        "gate-a",
        &facts(),
        "tester",
        BOUND_AT,
    );
    assert!(again.is_err());
    assert_eq!(fx.journal.tally().unwrap().jobs, 4);
}

#[test]
fn a_bundle_of_a_later_major_version_is_refused_864() {
    let mut fx = Fx::new();
    let bundle = fx.bound();
    let later = reseal(bundle, |b| {
        b.schema_version = SchemaVersion { major: 2, minor: 0 }
    });
    let verdict = fx.fresh(&later);
    matrix("schema_major", &verdict);
    assert_eq!(
        verdict,
        Verdict::Rejected(vec![Rejection::UnsupportedSchema {
            found: "2.0".into()
        }])
    );
    let text = later.to_text().unwrap();
    assert!(Bundle::read(&text).is_err());
}

#[test]
fn every_rejection_has_its_own_code_and_a_sentence_that_names_what_it_is_about_864() {
    let all = [
        Rejection::BundleTampered,
        Rejection::UnsupportedSchema {
            found: "2.0".into(),
        },
        Rejection::RunNotFinished,
        Rejection::RunFailed { exit: Some(1) },
        Rejection::RunDirty,
        Rejection::InputChanged,
        Rejection::WorktreeDirty,
        Rejection::PolicyChanged,
        Rejection::StepListChanged {
            missing: vec!["m".into()],
            extra: vec!["e".into()],
        },
        Rejection::StepMissing { step: "s".into() },
        Rejection::ToolchainChanged,
        Rejection::NotLatestRun {
            latest: "gate-a-2".into(),
        },
        Rejection::ReceiptMissing { step: "s".into() },
        Rejection::ReceiptTampered { step: "s".into() },
        Rejection::ReceiptRevised {
            step: "s".into(),
            bound: 1,
            latest: 2,
        },
        Rejection::ReceiptInputMismatch { step: "s".into() },
        Rejection::AttemptSuperseded {
            step: "s".into(),
            latest: 2,
        },
        Rejection::StepNotSucceeded {
            step: "s".into(),
            class: "unknown".into(),
        },
        Rejection::StepWarnings {
            step: "s".into(),
            warnings: 3,
        },
        Rejection::StepHeld { step: "s".into() },
    ];
    let mut codes: Vec<&str> = all.iter().map(Rejection::code).collect();
    codes.sort_unstable();
    codes.dedup();
    assert_eq!(codes.len(), all.len());
    for reason in &all {
        let text = reason.text();
        assert!(!text.is_empty());
        if let Rejection::StepListChanged { .. } = reason {
            assert!(text.contains('m') && text.contains('e'));
        }
        if matches!(
            reason,
            Rejection::StepMissing { .. } | Rejection::StepWarnings { .. }
        ) {
            assert!(text.contains('s'));
        }
        println!("REASON|{}|{}", reason.code(), text);
    }
}
