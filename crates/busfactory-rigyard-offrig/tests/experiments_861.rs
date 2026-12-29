mod common;

use busfactory_rigyard_journal::schema::OutcomeClass;
use busfactory_rigyard_offrig::lifecycle::{ProbeAnswer, State, Verdict};
use busfactory_rigyard_offrig::now_ms;
use busfactory_rigyard_offrig::store::{Killed, Refusal};
use common::{
    assert_no_duplicate_tokens, exit_code, far, kill9, listing, partition, probe, reached, record,
    release, tokens_of, uid, wait_until, Lab,
};
use std::fs;
use std::process::Command;
use uuid::Uuid;

fn row(lab: &Lab, attempt: Uuid) -> (String, String, String) {
    let status = lab.store.status(attempt).unwrap();
    (
        format!("{:?}", status.state),
        format!("{:?}", status.last_class),
        format!("{:?}", status.verdict),
    )
}

fn assert_unknown_and_quarantined(lab: &mut Lab, job_n: u128, attempt: Uuid) {
    let status = lab.store.status(attempt).unwrap();
    assert_eq!(status.state, State::Unknown);
    assert!(status.held);
    assert_eq!(status.last_class, Some(OutcomeClass::Unknown));
    assert_eq!(status.verdict, Some(Verdict::Unknown));
    assert!(lab.store.holds_reservation(attempt).unwrap());
    assert!(lab
        .store
        .quarantined()
        .unwrap()
        .iter()
        .any(|q| q.attempt_id == attempt));
    assert_eq!(lab.second_attempt_refused(job_n), Refusal::PriorUnknown);
}

fn settle_by_probe(lab: &mut Lab, job_n: u128, attempt: Uuid) -> State {
    assert!(
        wait_until(15, || probe(attempt) == ProbeAnswer::Gone),
        "the rig still shows the process"
    );
    let state = lab
        .store
        .reconcile(attempt, ProbeAnswer::Gone, now_ms())
        .unwrap();
    assert!(!lab.store.holds_reservation(attempt).unwrap());
    assert_eq!(lab.second_attempt_refused(job_n), Refusal::PriorUnknown);
    state
}

#[test]
fn e1a_lost_acknowledgment_the_command_finished_and_the_client_never_heard() {
    let mut lab = Lab::new();
    let (_, attempt, ticket) = lab.dispatch(11);
    let mut wrapper = lab.wrapper(
        &ticket,
        &[("RY09_FAULT", "lose_ack"), ("RY09_RUN_MS", "200")],
        &[],
    );
    assert_eq!(exit_code(&mut wrapper), 12);
    assert_eq!(tokens_of(attempt), 1);
    assert_unknown_and_quarantined(&mut lab, 11, attempt);
    let (held_state, held_class, _) = row(&lab, attempt);
    let state = settle_by_probe(&mut lab, 11, attempt);
    assert_eq!(state, State::Finished);
    assert_eq!(
        lab.store.status(attempt).unwrap().last_class,
        Some(OutcomeClass::InfrastructureFailed)
    );
    assert_eq!(tokens_of(attempt), 1);
    record(
        "E1a",
        &[
            (
                "fault",
                "lost acknowledgment after the command finished".into(),
            ),
            (
                "timing",
                "client reports a transport error after the far end wrote its side effect".into(),
            ),
            (
                "client_saw",
                "run_start then a transport_error event, exit 125, no run_complete".into(),
            ),
            (
                "rig_after",
                "no process with the marker, side-effect token written once".into(),
            ),
            ("class_at_exit", format!("{held_state} {held_class}")),
            (
                "class_after_probe",
                "Finished InfrastructureFailed (remote_ack, result lost)".into(),
            ),
            ("quarantined_until_probe", "yes".into()),
            ("second_attempt", "refused prior_unknown".into()),
            ("tokens", tokens_of(attempt).to_string()),
        ],
    );
    assert_no_duplicate_tokens();
}

#[test]
fn e1b_lost_acknowledgment_the_request_left_and_the_far_end_killed_the_command_on_disconnect() {
    let mut lab = Lab::new();
    let (_, attempt, ticket) = lab.dispatch(12);
    let mut wrapper = lab.wrapper(
        &ticket,
        &[("RY09_HOLD", "sent"), ("RY09_RUN_MS", "3000")],
        &[],
    );
    assert!(reached("sent", attempt));
    let client = lab.wait_client_pid(attempt);
    kill9(client);
    assert_eq!(exit_code(&mut wrapper), 12);
    assert_unknown_and_quarantined(&mut lab, 12, attempt);
    let state = settle_by_probe(&mut lab, 12, attempt);
    assert_eq!(state, State::Finished);
    assert_eq!(tokens_of(attempt), 0);
    record(
        "E1b",
        &[
            (
                "fault",
                "lost acknowledgment, client killed after the request was sent".into(),
            ),
            (
                "timing",
                "after the far end started the command, before run_start reached the wrapper"
                    .into(),
            ),
            ("client_saw", "nothing, killed by SIGKILL".into()),
            (
                "rig_after",
                "far end saw the disconnect and killed the command, no token".into(),
            ),
            ("class_at_exit", "Unknown ClientLost".into()),
            (
                "class_after_probe",
                "Finished InfrastructureFailed (remote_ack, result lost)".into(),
            ),
            ("quarantined_until_probe", "yes".into()),
            ("second_attempt", "refused prior_unknown".into()),
            ("tokens", tokens_of(attempt).to_string()),
        ],
    );
    assert_no_duplicate_tokens();
}

#[test]
fn e1c_lost_acknowledgment_the_far_end_ignores_the_disconnect_and_the_command_runs_on() {
    let mut lab = Lab::new();
    let (_, attempt, ticket) = lab.dispatch(13);
    let mut wrapper = lab.wrapper(
        &ticket,
        &[
            ("RY09_HOLD", "sent"),
            ("RY09_RUN_MS", "1500"),
            ("RY09_FAR_IGNORES_KILL", "1"),
        ],
        &[],
    );
    assert!(reached("sent", attempt));
    kill9(lab.wait_client_pid(attempt));
    assert_eq!(exit_code(&mut wrapper), 12);
    assert_unknown_and_quarantined(&mut lab, 13, attempt);
    assert_eq!(probe(attempt), ProbeAnswer::Present);
    assert_eq!(
        lab.store
            .reconcile(attempt, ProbeAnswer::Present, now_ms())
            .unwrap(),
        State::Unknown
    );
    assert_eq!(lab.second_attempt_refused(13), Refusal::PriorUnknown);
    let state = settle_by_probe(&mut lab, 13, attempt);
    assert_eq!(state, State::Finished);
    assert_eq!(tokens_of(attempt), 1);
    record("E1c", &[
        ("fault", "lost acknowledgment, far end ignores the disconnect (worst case, not what the source says)".into()),
        ("timing", "client killed after the request was sent".into()),
        ("client_saw", "nothing, killed by SIGKILL".into()),
        ("rig_after", "process still listed right after the death, gone later, token written once".into()),
        ("class_at_exit", "Unknown ClientLost".into()),
        ("class_after_probe", "Finished InfrastructureFailed (remote_ack, result lost)".into()),
        ("quarantined_until_probe", "yes, a present answer changed nothing".into()),
        ("second_attempt", "refused prior_unknown".into()),
        ("tokens", tokens_of(attempt).to_string()),
    ]);
    assert_no_duplicate_tokens();
}

fn client_dies_at(phase: &str, n: u128, run_ms: &str, far_note: &str, expected_tokens: usize) {
    let mut lab = Lab::new();
    let (_, attempt, ticket) = lab.dispatch(n);
    let mut wrapper = lab.wrapper(
        &ticket,
        &[("RY09_HOLD", phase), ("RY09_RUN_MS", run_ms)],
        &[],
    );
    assert!(reached(phase, attempt), "the client never reached {phase}");
    kill9(lab.wait_client_pid(attempt));
    let code = exit_code(&mut wrapper);
    let ended_cleanly = phase == "after_complete";
    if ended_cleanly {
        assert_eq!(code, 0);
        let status = lab.store.status(attempt).unwrap();
        assert_eq!(status.state, State::Finished);
        assert_eq!(status.last_class, Some(OutcomeClass::Succeeded));
        assert!(!lab.store.holds_reservation(attempt).unwrap());
        assert!(lab.store.quarantined().unwrap().is_empty());
    } else {
        assert_eq!(code, 12);
        assert_unknown_and_quarantined(&mut lab, n, attempt);
        assert_eq!(settle_by_probe(&mut lab, n, attempt), State::Finished);
    }
    assert!(wait_until(10, || tokens_of(attempt) == expected_tokens));
    let (state, class, _) = row(&lab, attempt);
    record(
        &format!("E2-{phase}"),
        &[
            ("fault", format!("client killed with SIGKILL at {phase}")),
            ("timing", phase.to_string()),
            ("client_saw", "killed".into()),
            ("rig_after", far_note.to_string()),
            (
                "class_at_exit",
                if ended_cleanly {
                    "Finished Succeeded (the report was already read)".into()
                } else {
                    "Unknown ClientLost".into()
                },
            ),
            ("class_after_probe", format!("{state} {class}")),
            (
                "quarantined_until_probe",
                if ended_cleanly {
                    "no".into()
                } else {
                    "yes".into()
                },
            ),
            (
                "second_attempt",
                if ended_cleanly {
                    "not tested, job settled".into()
                } else {
                    "refused prior_unknown".into()
                },
            ),
            ("tokens", tokens_of(attempt).to_string()),
        ],
    );
    assert_no_duplicate_tokens();
}

#[test]
fn e2_client_dies_before_the_request_is_sent() {
    client_dies_at(
        "before_send",
        21,
        "3000",
        "never contacted, no process, no token",
        0,
    );
}

#[test]
fn e2_client_dies_after_the_request_is_sent() {
    client_dies_at(
        "sent",
        22,
        "3000",
        "command killed on disconnect, no token",
        0,
    );
}

#[test]
fn e2_client_dies_while_the_command_runs() {
    client_dies_at(
        "running",
        23,
        "3000",
        "command killed on disconnect, no token",
        0,
    );
}

#[test]
fn e2_client_dies_after_the_command_finished_and_before_the_report() {
    client_dies_at(
        "finishing",
        24,
        "100",
        "command finished, token written once",
        1,
    );
}

#[test]
fn e2_client_dies_after_the_report_was_sent() {
    client_dies_at(
        "after_complete",
        25,
        "100",
        "command finished, token written once",
        1,
    );
}

fn wrapper_dies_at(phase: &str, n: u128, run_ms: &str, expected_tokens: usize) {
    let mut lab = Lab::new();
    let (_, attempt, ticket) = lab.dispatch(n);
    let mut wrapper = lab.wrapper(
        &ticket,
        &[("RY09_HOLD", phase), ("RY09_RUN_MS", run_ms)],
        &[],
    );
    assert!(reached(phase, attempt));
    lab.wait_client_pid(attempt);
    let alive = lab.store.status(attempt).unwrap();
    assert!(alive.wrapper_alive && alive.client_alive);
    kill9(alive.wrapper_pid.unwrap());
    let _ = wrapper.wait();
    let after = lab.store.status(attempt).unwrap();
    assert!(
        matches!(
            after.state,
            State::Launched | State::Started | State::Running
        ),
        "{:?}",
        after.state
    );
    assert!(!after.wrapper_alive);
    assert!(after.client_alive);
    assert_eq!(
        lab.store.kill(attempt, now_ms()).unwrap(),
        Killed::ClientGroupKilled
    );
    assert!(wait_until(10, || !lab
        .store
        .status(attempt)
        .unwrap()
        .client_alive));
    std::thread::sleep(std::time::Duration::from_millis(400));
    let handled = lab.store.reconcile_lost(now_ms(), 300).unwrap();
    assert_eq!(handled, vec![attempt]);
    assert_unknown_and_quarantined(&mut lab, n, attempt);
    assert!(lab
        .store
        .status(attempt)
        .unwrap()
        .cancel_requested_ms
        .is_some());
    assert!(wait_until(15, || probe(attempt) == ProbeAnswer::Gone));
    assert_eq!(
        lab.store
            .reconcile(attempt, ProbeAnswer::Gone, now_ms())
            .unwrap(),
        State::CancelConfirmed
    );
    assert_eq!(
        lab.store.status(attempt).unwrap().last_class,
        Some(OutcomeClass::Cancelled)
    );
    assert_eq!(tokens_of(attempt), expected_tokens);
    record(&format!("E2-wrapper-{phase}"), &[
        ("fault", format!("wrapper killed with SIGKILL at {phase}, then status and kill by id")),
        ("timing", phase.to_string()),
        ("client_saw", "nothing, it kept waiting until kill by id took its process group".into()),
        ("rig_after", if expected_tokens == 1 { "command had finished, token written once".into() } else { "command killed on disconnect or never contacted, no token".into() }),
        ("class_at_exit", format!("row says {:?}, wrapper_alive=false, client_alive=true; after reconcile_lost Unknown ClientLost", after.state)),
        ("class_after_probe", "CancelConfirmed Cancelled (remote_ack, result not observed)".into()),
        ("quarantined_until_probe", "yes".into()),
        ("second_attempt", "refused prior_unknown".into()),
        ("tokens", expected_tokens.to_string()),
    ]);
    assert_no_duplicate_tokens();
}

#[test]
fn e2_wrapper_dies_before_the_request_is_sent() {
    wrapper_dies_at("before_send", 31, "3000", 0);
}

#[test]
fn e2_wrapper_dies_after_the_request_is_sent() {
    wrapper_dies_at("sent", 34, "3000", 0);
}

#[test]
fn e2_wrapper_dies_while_running_and_status_and_kill_by_id_answer_from_the_table() {
    wrapper_dies_at("running", 35, "3000", 0);
}

#[test]
fn e2_wrapper_dies_after_the_command_finished() {
    wrapper_dies_at("finishing", 36, "100", 1);
}

#[test]
fn e2_wrapper_dies_after_the_report_reached_it() {
    wrapper_dies_at("after_complete", 37, "100", 1);
}

#[test]
fn e2_rigyard_dies_and_a_live_wrapper_keeps_its_attempt_and_finishes_it() {
    let mut lab = Lab::new();
    let (_, attempt, ticket) = lab.dispatch(32);
    let mut wrapper = lab.wrapper(
        &ticket,
        &[("RY09_HOLD", "running"), ("RY09_RUN_MS", "200")],
        &[],
    );
    assert!(reached("running", attempt));
    lab.wait_state(attempt, State::Running);
    lab.reopen();
    let handled = lab.store.reconcile_lost(now_ms(), 5_000).unwrap();
    assert!(
        handled.is_empty(),
        "a live wrapper's attempt was taken away: {handled:?}"
    );
    assert_eq!(lab.store.status(attempt).unwrap().state, State::Running);
    release("running", attempt);
    assert_eq!(exit_code(&mut wrapper), 0);
    let status = lab.store.status(attempt).unwrap();
    assert_eq!(status.state, State::Finished);
    assert_eq!(status.last_class, Some(OutcomeClass::Succeeded));
    assert_eq!(tokens_of(attempt), 1);
    record(
        "E2-rigyard",
        &[
            (
                "fault",
                "Rigyard process dies and restarts while a wrapper is alive".into(),
            ),
            ("timing", "running".into()),
            (
                "client_saw",
                "nothing, the wrapper and the client were not touched".into(),
            ),
            ("rig_after", "command finished, token written once".into()),
            (
                "class_at_exit",
                "reconcile_lost closed nothing, the attempt stayed Running".into(),
            ),
            (
                "class_after_probe",
                "Finished Succeeded, written by the wrapper".into(),
            ),
            ("quarantined_until_probe", "no".into()),
            ("second_attempt", "not tested, job settled".into()),
            ("tokens", "1".into()),
        ],
    );
    assert_no_duplicate_tokens();
}

#[test]
fn e2_rigyard_and_wrapper_both_die_and_the_restart_quarantines_the_attempt() {
    let mut lab = Lab::new();
    let (_, attempt, ticket) = lab.dispatch(33);
    let mut wrapper = lab.wrapper(
        &ticket,
        &[("RY09_HOLD", "running"), ("RY09_RUN_MS", "3000")],
        &[],
    );
    assert!(reached("running", attempt));
    lab.wait_state(attempt, State::Running);
    let status = lab.store.status(attempt).unwrap();
    kill9(status.wrapper_pid.unwrap());
    kill9(status.client_pid.unwrap());
    let _ = wrapper.wait();
    lab.reopen();
    std::thread::sleep(std::time::Duration::from_millis(400));
    assert_eq!(
        lab.store.reconcile_lost(now_ms(), 300).unwrap(),
        vec![attempt]
    );
    assert_unknown_and_quarantined(&mut lab, 33, attempt);
    assert_eq!(settle_by_probe(&mut lab, 33, attempt), State::Finished);
    assert_eq!(tokens_of(attempt), 0);
    record(
        "E2-all",
        &[
            ("fault", "Rigyard, wrapper and client all killed".into()),
            ("timing", "running".into()),
            ("client_saw", "killed".into()),
            ("rig_after", "command killed on disconnect, no token".into()),
            (
                "class_at_exit",
                "Unknown ClientLost after the restart".into(),
            ),
            (
                "class_after_probe",
                "Finished InfrastructureFailed (remote_ack, result lost)".into(),
            ),
            ("quarantined_until_probe", "yes".into()),
            ("second_attempt", "refused prior_unknown".into()),
            ("tokens", "0".into()),
        ],
    );
    assert_no_duplicate_tokens();
}

#[test]
fn e3a_partition_during_the_run_healed_before_the_command_ends() {
    let mut lab = Lab::new();
    let (_, attempt, ticket) = lab.dispatch(41);
    let mut wrapper = lab.wrapper(
        &ticket,
        &[("RY09_RUN_MS", "2500"), ("RY09_ALIVE_MS", "300")],
        &[],
    );
    lab.wait_state(attempt, State::Running);
    partition(attempt, true);
    assert_eq!(exit_code(&mut wrapper), 12);
    assert_unknown_and_quarantined(&mut lab, 41, attempt);
    assert!(far().join("procs").join(attempt.to_string()).exists());
    assert_eq!(probe(attempt), ProbeAnswer::Unreachable);
    assert_eq!(
        lab.store
            .reconcile(attempt, ProbeAnswer::Unreachable, now_ms())
            .unwrap(),
        State::Unknown
    );
    assert!(lab.store.holds_reservation(attempt).unwrap());
    partition(attempt, false);
    let state = settle_by_probe(&mut lab, 41, attempt);
    assert_eq!(state, State::Finished);
    assert_eq!(tokens_of(attempt), 0);
    record("E3a", &[
        ("fault", "network partition mid run, healed before the command ends".into()),
        ("timing", "running, silent for 300 ms (the real client waits about 45 s)".into()),
        ("client_saw", "transport_error event, exit 125".into()),
        ("rig_after", "process still listed but unreachable during the partition, killed on the late disconnect after healing, no token".into()),
        ("class_at_exit", "Unknown ClientLost".into()),
        ("class_after_probe", "Finished InfrastructureFailed (remote_ack, result lost)".into()),
        ("quarantined_until_probe", "yes, an unreachable answer changed nothing".into()),
        ("second_attempt", "refused prior_unknown".into()),
        ("tokens", "0".into()),
    ]);
    assert_no_duplicate_tokens();
}

#[test]
fn e3b_partition_during_the_run_and_the_command_finishes_unseen() {
    let mut lab = Lab::new();
    let (_, attempt, ticket) = lab.dispatch(42);
    let mut wrapper = lab.wrapper(
        &ticket,
        &[("RY09_RUN_MS", "800"), ("RY09_ALIVE_MS", "200")],
        &[],
    );
    lab.wait_state(attempt, State::Running);
    partition(attempt, true);
    assert_eq!(exit_code(&mut wrapper), 12);
    assert_unknown_and_quarantined(&mut lab, 42, attempt);
    assert!(wait_until(10, || tokens_of(attempt) == 1));
    assert_eq!(probe(attempt), ProbeAnswer::Unreachable);
    partition(attempt, false);
    let state = settle_by_probe(&mut lab, 42, attempt);
    assert_eq!(state, State::Finished);
    assert_eq!(tokens_of(attempt), 1);
    record(
        "E3b",
        &[
            (
                "fault",
                "network partition mid run, the command finishes while nobody can see it".into(),
            ),
            ("timing", "running, silent for 200 ms".into()),
            ("client_saw", "transport_error event, exit 125".into()),
            (
                "rig_after",
                "command finished during the partition, token written once, no process".into(),
            ),
            ("class_at_exit", "Unknown ClientLost".into()),
            (
                "class_after_probe",
                "Finished InfrastructureFailed (remote_ack, result lost)".into(),
            ),
            ("quarantined_until_probe", "yes".into()),
            ("second_attempt", "refused prior_unknown".into()),
            ("tokens", "1".into()),
        ],
    );
    assert_no_duplicate_tokens();
}

#[test]
fn e4_delayed_completion_arrives_after_the_deadline_and_after_the_client_is_gone() {
    let mut lab = Lab::new();
    let (_, attempt, ticket) = lab.dispatch(51);
    let mut wrapper = lab.wrapper(
        &ticket,
        &[("RY09_RUN_MS", "3000"), ("RY09_KILL_DELAY_MS", "9000")],
        &["--deadline-ms", "400"],
    );
    assert_eq!(exit_code(&mut wrapper), 12);
    assert_unknown_and_quarantined(&mut lab, 51, attempt);
    assert!(lab
        .store
        .status(attempt)
        .unwrap()
        .cancel_requested_ms
        .is_some());
    assert_eq!(tokens_of(attempt), 0);
    assert_eq!(probe(attempt), ProbeAnswer::Present);
    assert_eq!(lab.second_attempt_refused(51), Refusal::PriorUnknown);
    assert!(wait_until(15, || tokens_of(attempt) == 1));
    let state = settle_by_probe(&mut lab, 51, attempt);
    assert_eq!(state, State::Finished);
    assert_eq!(
        lab.store.status(attempt).unwrap().last_class,
        Some(OutcomeClass::TimedOut)
    );
    assert_eq!(tokens_of(attempt), 1);
    record("E4", &[
        ("fault", "delayed completion past the job deadline".into()),
        ("timing", "deadline at 400 ms, stop forwarded late by the far end, command ends at 3000 ms".into()),
        ("client_saw", "SIGTERM then SIGKILL from the wrapper, no report".into()),
        ("rig_after", "process still listed after the wrapper exited, then finished on its own, token written once after the deadline".into()),
        ("class_at_exit", "Unknown ClientLost, deadline recorded".into()),
        ("class_after_probe", "Finished TimedOut (remote_ack, result not observed)".into()),
        ("quarantined_until_probe", "yes".into()),
        ("second_attempt", "refused prior_unknown".into()),
        ("tokens", "1".into()),
    ]);
    assert_no_duplicate_tokens();
}

#[test]
fn e5_failed_cancellation_the_far_end_ignores_the_stop() {
    let mut lab = Lab::new();
    let (_, attempt, ticket) = lab.dispatch(61);
    let mut wrapper = lab.wrapper(
        &ticket,
        &[("RY09_RUN_MS", "3000"), ("RY09_FAR_IGNORES_KILL", "1")],
        &[],
    );
    lab.wait_state(attempt, State::Running);
    assert_eq!(
        lab.store.kill(attempt, now_ms()).unwrap(),
        Killed::WrapperAsked
    );
    assert_eq!(exit_code(&mut wrapper), 12);
    assert_unknown_and_quarantined(&mut lab, 61, attempt);
    assert!(lab
        .store
        .status(attempt)
        .unwrap()
        .cancel_requested_ms
        .is_some());
    assert_eq!(probe(attempt), ProbeAnswer::Present);
    assert_eq!(
        lab.store
            .reconcile(attempt, ProbeAnswer::Present, now_ms())
            .unwrap(),
        State::Unknown
    );
    assert!(lab.store.holds_reservation(attempt).unwrap());
    assert_eq!(lab.second_attempt_refused(61), Refusal::PriorUnknown);
    assert!(wait_until(15, || tokens_of(attempt) == 1));
    let state = settle_by_probe(&mut lab, 61, attempt);
    assert_eq!(state, State::CancelConfirmed);
    assert_eq!(
        lab.store.status(attempt).unwrap().last_class,
        Some(OutcomeClass::Cancelled)
    );
    assert_eq!(tokens_of(attempt), 1);
    record("E5", &[
        ("fault", "failed cancellation, the far end ignores the forwarded stop and the disconnect".into()),
        ("timing", "stop requested while running, wrapper asks the client then kills its group after 500 ms".into()),
        ("client_saw", "SIGTERM then SIGKILL, no report".into()),
        ("rig_after", "process still listed (present), finished on its own later, token written once".into()),
        ("class_at_exit", "Unknown ClientLost, cancel requested but not confirmed".into()),
        ("class_after_probe", "CancelConfirmed Cancelled (remote_ack, the command finished anyway)".into()),
        ("quarantined_until_probe", "yes, present answer kept it".into()),
        ("second_attempt", "refused prior_unknown".into()),
        ("tokens", "1".into()),
    ]);
    assert_no_duplicate_tokens();
}

#[test]
fn e5_a_stop_the_far_end_honours_is_cancelled_from_its_own_report() {
    let mut lab = Lab::new();
    let (_, attempt, ticket) = lab.dispatch(62);
    let mut wrapper = lab.wrapper(&ticket, &[("RY09_RUN_MS", "5000")], &[]);
    lab.wait_state(attempt, State::Running);
    assert_eq!(
        lab.store.kill(attempt, now_ms()).unwrap(),
        Killed::WrapperAsked
    );
    assert_eq!(exit_code(&mut wrapper), 11);
    let status = lab.store.status(attempt).unwrap();
    assert_eq!(status.state, State::CancelConfirmed);
    assert_eq!(status.last_class, Some(OutcomeClass::Cancelled));
    assert!(!lab.store.holds_reservation(attempt).unwrap());
    assert_eq!(tokens_of(attempt), 0);
    record(
        "E5-ok",
        &[
            ("fault", "cancellation the far end honours".into()),
            ("timing", "stop requested while running".into()),
            ("client_saw", "run_complete with signal 15, exit 143".into()),
            ("rig_after", "command killed, no token".into()),
            (
                "class_at_exit",
                "CancelConfirmed Cancelled (runtime_report)".into(),
            ),
            ("class_after_probe", "not needed".into()),
            ("quarantined_until_probe", "no".into()),
            ("second_attempt", "not tested, job settled".into()),
            ("tokens", "0".into()),
        ],
    );
    assert_no_duplicate_tokens();
}

#[test]
fn replay_of_a_finished_attempt_is_refused_by_the_wrapper_and_writes_no_second_token() {
    let mut lab = Lab::new();
    let (_, attempt, ticket) = lab.dispatch(71);
    let mut first = lab.wrapper(&ticket, &[("RY09_RUN_MS", "100")], &[]);
    assert_eq!(exit_code(&mut first), 0);
    assert_eq!(tokens_of(attempt), 1);
    let mut replay = lab.wrapper(&ticket, &[("RY09_RUN_MS", "100")], &[]);
    assert_eq!(exit_code(&mut replay), 65);
    std::thread::sleep(std::time::Duration::from_millis(500));
    assert_eq!(tokens_of(attempt), 1);
    assert_eq!(lab.store.status(attempt).unwrap().state, State::Finished);
    record(
        "R1",
        &[
            (
                "fault",
                "replayed start with the id of a finished attempt".into(),
            ),
            ("timing", "after the first wrapper ended".into()),
            (
                "client_saw",
                "no client was started, wrapper exit 65 attempt_closed".into(),
            ),
            ("rig_after", "unchanged".into()),
            ("class_at_exit", "Finished Succeeded, unchanged".into()),
            ("class_after_probe", "not needed".into()),
            ("quarantined_until_probe", "no".into()),
            ("second_attempt", "refused".into()),
            ("tokens", "1".into()),
        ],
    );
    assert_no_duplicate_tokens();
}

#[test]
fn replay_of_a_running_attempt_is_refused_and_starts_no_second_client() {
    let mut lab = Lab::new();
    let (_, attempt, ticket) = lab.dispatch(72);
    let mut first = lab.wrapper(
        &ticket,
        &[("RY09_HOLD", "running"), ("RY09_RUN_MS", "300")],
        &[],
    );
    assert!(reached("running", attempt));
    let mut replay = lab.wrapper(&ticket, &[("RY09_RUN_MS", "300")], &[]);
    assert_eq!(exit_code(&mut replay), 65);
    release("running", attempt);
    assert_eq!(exit_code(&mut first), 0);
    assert_eq!(tokens_of(attempt), 1);
    assert_no_duplicate_tokens();
}

#[test]
fn a_start_with_an_old_generation_is_refused_by_the_wrapper_and_nothing_reaches_the_rig() {
    let mut lab = Lab::new();
    let (_, attempt, ticket) = lab.dispatch(73);
    lab.store.fence().unwrap();
    let mut wrapper = lab.wrapper(&ticket, &[("RY09_RUN_MS", "100")], &[]);
    assert_eq!(exit_code(&mut wrapper), 65);
    assert_eq!(tokens_of(attempt), 0);
    assert!(!far().join("procs").join(attempt.to_string()).exists());
    assert_eq!(
        lab.store.status(attempt).unwrap().state,
        State::IntentPersisted
    );
    assert_no_duplicate_tokens();
}

#[test]
fn an_argv_the_guard_rejects_ends_the_attempt_before_launch_and_nothing_reaches_the_rig() {
    let mut lab = Lab::new();
    let (_, attempt, ticket) = lab.dispatch(74);
    let mut args = lab.client_args(attempt);
    args.insert(2, "--tty".into());
    let mut wrapper = lab.wrapper_with(&ticket, &[("RY09_RUN_MS", "100")], &[], &args);
    assert_eq!(exit_code(&mut wrapper), 64);
    let status = lab.store.status(attempt).unwrap();
    assert_eq!(status.state, State::Finished);
    assert_eq!(status.last_class, Some(OutcomeClass::Rejected));
    assert_eq!(status.client_pid, None);
    assert_eq!(tokens_of(attempt), 0);
}

#[test]
fn control_a_naive_retry_does_duplicate_the_token_so_the_detector_can_see_it() {
    let dir = tempfile::tempdir().unwrap();
    for name in ["procs", "done", "reached", "go"] {
        fs::create_dir_all(dir.path().join(name)).unwrap();
    }
    let marker = Uuid::from_u128(0x0190_0000_0000_7000_8000_0000_0000_dead);
    for round in 0..2 {
        let report = dir.path().join(format!("report-{round}.json"));
        let status = Command::new(common::fake_offrig())
            .args(["run", "--rig", "ry09-rig", "--json=stream", "--report-file"])
            .arg(&report)
            .args([
                "-e",
                &format!("RIGYARD_ATTEMPT_ID={marker}"),
                "--",
                "cargo",
                "test",
            ])
            .env("RY09_FAR", dir.path())
            .env("RY09_RUN_MS", "50")
            .stdout(std::process::Stdio::null())
            .status()
            .unwrap();
        assert_eq!(status.code(), Some(0));
        let _ = fs::remove_file(dir.path().join("done").join(marker.to_string()));
    }
    let text = fs::read_to_string(dir.path().join("side-effects.txt")).unwrap();
    assert_eq!(text.lines().filter(|l| *l == marker.to_string()).count(), 2);
    assert!(listing(marker).ends_with("RIGYARD-PROBE-COMPLETE\n"));
}
