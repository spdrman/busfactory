use busfactory_rigyard_journal::schema::{EndEvidence, OutcomeClass, UnknownReason};
use busfactory_rigyard_offrig::lifecycle::{
    judge, next, probe_answer, ChildEnd, Event, ProbeAnswer, Seen, State, Terminal, Verdict,
};
use uuid::Uuid;

const PROBE_COMPLETE: &str = "RIGYARD-PROBE-COMPLETE";

const ALL_STATES: [State; 8] = [
    State::IntentPersisted,
    State::Launched,
    State::Started,
    State::Running,
    State::CancelRequested,
    State::Finished,
    State::CancelConfirmed,
    State::Unknown,
];

fn all_events() -> Vec<Event> {
    let mut events = vec![
        Event::Claim,
        Event::RunStart,
        Event::Output,
        Event::Tick,
        Event::Cancel { deadline: false },
        Event::Cancel { deadline: true },
        Event::Lost,
        Event::ProbeGone {
            cancel_requested: false,
        },
        Event::ProbeGone {
            cancel_requested: true,
        },
        Event::ProbePresent,
        Event::ProbeUnreachable,
    ];
    events.extend(OutcomeClass::ALL.map(Event::Settled));
    events
}

fn seen(run_start: bool, terminal: Option<Terminal>, child: ChildEnd) -> Seen {
    Seen {
        run_start,
        terminal,
        child,
        cancel_requested: false,
        deadline_kill: false,
    }
}

fn complete(exit_code: Option<i32>, signal: Option<i32>, error_code: Option<&str>) -> Terminal {
    Terminal::RunComplete {
        exit_code,
        signal,
        error_code: error_code.map(String::from),
    }
}

fn error(code: &str) -> Terminal {
    Terminal::Error { code: code.into() }
}

#[test]
fn the_happy_path_walks_every_named_state_once() {
    let mut state = State::IntentPersisted;
    let mut walked = vec![state];
    for event in [
        Event::Claim,
        Event::RunStart,
        Event::Tick,
        Event::Settled(OutcomeClass::Succeeded),
    ] {
        state = next(state, event).unwrap();
        walked.push(state);
    }
    assert_eq!(
        walked,
        [
            State::IntentPersisted,
            State::Launched,
            State::Started,
            State::Running,
            State::Finished
        ]
    );
}

#[test]
fn a_cancel_walks_to_cancel_requested_and_a_proven_cancel_confirms() {
    let requested = next(State::Running, Event::Cancel { deadline: false }).unwrap();
    assert_eq!(requested, State::CancelRequested);
    assert_eq!(
        next(requested, Event::Settled(OutcomeClass::Cancelled)).unwrap(),
        State::CancelConfirmed
    );
}

#[test]
fn losing_the_client_in_any_open_state_ends_unknown() {
    for state in [
        State::Launched,
        State::Started,
        State::Running,
        State::CancelRequested,
    ] {
        assert_eq!(
            next(state, Event::Lost).unwrap(),
            State::Unknown,
            "{state:?}"
        );
        assert_eq!(
            next(state, Event::Settled(OutcomeClass::Unknown)).unwrap(),
            State::Unknown
        );
    }
}

#[test]
fn a_finished_or_confirmed_attempt_takes_no_event() {
    for state in [State::Finished, State::CancelConfirmed] {
        for event in all_events() {
            assert!(next(state, event).is_err(), "{state:?} accepted {event:?}");
        }
    }
}

#[test]
fn unknown_only_leaves_through_a_probe_that_proves_the_process_gone() {
    for event in all_events() {
        let to = next(State::Unknown, event);
        match event {
            Event::ProbeGone {
                cancel_requested: false,
            } => assert_eq!(to.unwrap(), State::Finished),
            Event::ProbeGone {
                cancel_requested: true,
            } => assert_eq!(to.unwrap(), State::CancelConfirmed),
            Event::Cancel { .. } | Event::Lost | Event::ProbePresent | Event::ProbeUnreachable => {
                assert_eq!(to.unwrap(), State::Unknown, "{event:?}")
            }
            _ => assert!(to.is_err(), "unknown accepted {event:?}"),
        }
    }
}

#[test]
fn no_event_moves_an_attempt_back_toward_launched() {
    let rank = |s: State| match s {
        State::IntentPersisted => 0,
        State::Launched => 1,
        State::Started => 2,
        State::Running => 3,
        State::CancelRequested => 4,
        State::Finished | State::CancelConfirmed | State::Unknown => 5,
    };
    for state in ALL_STATES {
        for event in all_events() {
            if let Ok(to) = next(state, event) {
                if state != State::Unknown {
                    assert!(rank(to) >= rank(state), "{state:?} -> {to:?} on {event:?}");
                }
            }
        }
    }
}

#[test]
fn only_a_claimed_intent_launches() {
    for state in ALL_STATES {
        let moved = next(state, Event::Claim);
        assert_eq!(moved.is_ok(), state == State::IntentPersisted, "{state:?}");
    }
}

#[test]
fn state_names_round_trip() {
    for state in ALL_STATES {
        assert_eq!(State::parse(state.as_str()), Some(state));
    }
    assert_eq!(State::parse("ended"), None);
}

#[test]
fn verdicts_map_the_seven_classes_to_finished_failed_cancelled_unknown() {
    let expected = [
        (OutcomeClass::Succeeded, Verdict::Finished),
        (OutcomeClass::CommandFailed, Verdict::Failed),
        (OutcomeClass::Cancelled, Verdict::Cancelled),
        (OutcomeClass::TimedOut, Verdict::Failed),
        (OutcomeClass::Rejected, Verdict::Failed),
        (OutcomeClass::InfrastructureFailed, Verdict::Failed),
        (OutcomeClass::Unknown, Verdict::Unknown),
    ];
    for class in OutcomeClass::ALL {
        let want = expected.iter().find(|(c, _)| *c == class).unwrap().1;
        assert_eq!(Verdict::of(class), want, "{class:?}");
    }
}

#[test]
fn a_report_with_exit_zero_is_finished() {
    let outcome = judge(&seen(
        true,
        Some(complete(Some(0), None, None)),
        ChildEnd::Exited(0),
    ));
    assert_eq!(outcome.class, OutcomeClass::Succeeded);
    assert_eq!(outcome.end_evidence, EndEvidence::RuntimeReport);
    assert_eq!(outcome.command_exit_code, Some(0));
}

#[test]
fn a_report_with_exit_101_is_failed_with_the_command_exit_kept() {
    let outcome = judge(&seen(
        true,
        Some(complete(Some(101), None, None)),
        ChildEnd::Exited(101),
    ));
    assert_eq!(outcome.class, OutcomeClass::CommandFailed);
    assert_eq!(outcome.command_exit_code, Some(101));
}

#[test]
fn a_remote_command_that_exits_125_is_its_own_exit_not_an_offrig_failure() {
    let outcome = judge(&seen(
        true,
        Some(complete(Some(125), None, None)),
        ChildEnd::Exited(125),
    ));
    assert_eq!(outcome.class, OutcomeClass::CommandFailed);
}

#[test]
fn a_bare_125_without_a_terminal_event_is_unknown_never_a_command_result() {
    let outcome = judge(&seen(true, None, ChildEnd::Exited(125)));
    assert_eq!(outcome.class, OutcomeClass::Unknown);
    assert_eq!(outcome.unknown_reason, Some(UnknownReason::ReportMissing));
    assert_eq!(outcome.end_evidence, EndEvidence::None);
}

#[test]
fn a_client_killed_by_a_signal_is_unknown_client_lost() {
    let outcome = judge(&seen(true, None, ChildEnd::Signaled(9)));
    assert_eq!(outcome.class, OutcomeClass::Unknown);
    assert_eq!(outcome.unknown_reason, Some(UnknownReason::ClientLost));
}

#[test]
fn a_transport_error_after_the_run_started_is_unknown_not_infrastructure_failed() {
    let outcome = judge(&seen(
        true,
        Some(error("transport_error")),
        ChildEnd::Exited(125),
    ));
    assert_eq!(outcome.class, OutcomeClass::Unknown);
    assert_eq!(outcome.unknown_reason, Some(UnknownReason::ClientLost));
    assert_eq!(outcome.error_code.as_deref(), Some("transport_error"));
}

#[test]
fn a_transport_error_before_any_run_start_is_still_unknown_because_the_request_may_have_left() {
    let outcome = judge(&seen(
        false,
        Some(error("transport_error")),
        ChildEnd::Exited(125),
    ));
    assert_eq!(outcome.class, OutcomeClass::Unknown);
}

#[test]
fn config_error_and_daemon_unreachable_before_start_are_rejected_never_ran() {
    for code in ["config_error", "daemon_unreachable"] {
        let outcome = judge(&seen(false, Some(error(code)), ChildEnd::Exited(125)));
        assert_eq!(outcome.class, OutcomeClass::Rejected, "{code}");
        assert_eq!(outcome.end_evidence, EndEvidence::RuntimeReport);
        assert_eq!(outcome.command_exit_code, None);
    }
}

#[test]
fn config_error_after_a_run_start_is_not_trusted_as_never_ran() {
    let outcome = judge(&seen(
        true,
        Some(error("config_error")),
        ChildEnd::Exited(125),
    ));
    assert_eq!(outcome.class, OutcomeClass::Unknown);
}

#[test]
fn a_writeback_conflict_keeps_the_command_result() {
    let outcome = judge(&seen(
        true,
        Some(complete(Some(0), None, Some("writeback_conflict"))),
        ChildEnd::Exited(124),
    ));
    assert_eq!(outcome.class, OutcomeClass::Succeeded);
}

#[test]
fn a_cancel_that_the_remote_acknowledged_with_a_signal_is_cancelled() {
    let mut s = seen(
        true,
        Some(complete(None, Some(15), None)),
        ChildEnd::Exited(143),
    );
    s.cancel_requested = true;
    let outcome = judge(&s);
    assert_eq!(outcome.class, OutcomeClass::Cancelled);
    assert_eq!(outcome.end_evidence, EndEvidence::RuntimeReport);
}

#[test]
fn the_same_signal_without_a_cancel_request_is_not_cancelled() {
    let outcome = judge(&seen(
        true,
        Some(complete(None, Some(15), None)),
        ChildEnd::Exited(143),
    ));
    assert_ne!(outcome.class, OutcomeClass::Cancelled);
}

#[test]
fn a_deadline_that_the_remote_acknowledged_is_timed_out() {
    let mut s = seen(
        true,
        Some(complete(None, Some(15), None)),
        ChildEnd::Exited(143),
    );
    s.deadline_kill = true;
    s.cancel_requested = true;
    assert_eq!(judge(&s).class, OutcomeClass::TimedOut);
}

#[test]
fn a_report_seen_before_the_client_was_killed_still_counts() {
    let outcome = judge(&seen(
        true,
        Some(complete(Some(0), None, None)),
        ChildEnd::Signaled(9),
    ));
    assert_eq!(outcome.class, OutcomeClass::Succeeded);
}

#[test]
fn every_judged_outcome_passes_the_journal_validation() {
    use busfactory_rigyard_journal::schema::TargetKind;
    let cases = [
        seen(
            true,
            Some(complete(Some(0), None, None)),
            ChildEnd::Exited(0),
        ),
        seen(
            true,
            Some(complete(Some(101), None, None)),
            ChildEnd::Exited(101),
        ),
        seen(
            true,
            Some(complete(None, Some(15), None)),
            ChildEnd::Exited(143),
        ),
        seen(true, None, ChildEnd::Exited(0)),
        seen(true, None, ChildEnd::Signaled(9)),
        seen(false, Some(error("config_error")), ChildEnd::Exited(125)),
        seen(true, Some(error("transport_error")), ChildEnd::Exited(125)),
    ];
    for case in cases {
        judge(&case).validate(TargetKind::Offrig, true).unwrap();
    }
}

fn id() -> Uuid {
    Uuid::from_u128(0x0190_0000_0000_7000_8000_0000_0000_0861)
}

#[test]
fn a_complete_listing_without_the_marker_proves_gone() {
    let listing = format!("pid=10 env OTHER=1\n{PROBE_COMPLETE}\n");
    assert_eq!(probe_answer(&listing, id()), ProbeAnswer::Gone);
}

#[test]
fn a_listing_with_the_marker_is_present() {
    let listing = format!("pid=10 env RIGYARD_ATTEMPT_ID={}\n{PROBE_COMPLETE}\n", id());
    assert_eq!(probe_answer(&listing, id()), ProbeAnswer::Present);
}

#[test]
fn a_listing_without_the_completion_line_is_unreachable_even_if_empty_of_the_marker() {
    assert_eq!(probe_answer("", id()), ProbeAnswer::Unreachable);
    assert_eq!(
        probe_answer(
            "ssh: connect to host rig port 22: Connection timed out\n",
            id()
        ),
        ProbeAnswer::Unreachable
    );
    assert_eq!(
        probe_answer("pid=10 env OTHER=1\n", id()),
        ProbeAnswer::Unreachable
    );
}

#[test]
fn the_marker_in_a_line_that_is_not_a_process_does_not_count() {
    let listing = format!("note: looking for {}\n{PROBE_COMPLETE}\n", id());
    assert_eq!(probe_answer(&listing, id()), ProbeAnswer::Gone);
}
