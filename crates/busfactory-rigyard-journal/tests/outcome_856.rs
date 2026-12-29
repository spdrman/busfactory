mod common;

use busfactory_rigyard_journal::classify::*;
use busfactory_rigyard_journal::schema::*;
use common::*;

const EVIDENCE: [EndEvidence; 4] = [
    EndEvidence::None,
    EndEvidence::LocalChildReaped,
    EndEvidence::RuntimeReport,
    EndEvidence::RemoteAck,
];

fn report(error: Option<&str>, exit: Option<i32>, signal: Option<i32>) -> RunReport {
    RunReport {
        error_code: error.map(String::from),
        command_exit_code: exit,
        signal,
    }
}

fn row(source: &str, code: u8, context: &str, c: Classification) -> String {
    format!(
        "{source},{code},{context},{},{},{}",
        c.class.as_str(),
        c.unknown_reason
            .map_or("-".to_string(), |r| format!("{r:?}")),
        c.write_back.map_or("-".to_string(), |w| format!("{w:?}")),
    )
}

fn table() -> String {
    let mut rows = vec!["source,code,context,class,unknown_reason,write_back".to_string()];
    for code in DEPOT_WRAPPER_CODES {
        for launched in [false, true] {
            let context = format!("launch_confirmed={launched}");
            rows.push(match classify_depot_code(code, launched) {
                Some(c) => row("depot_wrapper", code, &context, c),
                None => format!("depot_wrapper,{code},{context},not_an_outcome,-,-"),
            });
        }
    }
    for code in [0u8, 1, 2, 124, 125, 126, 127, 130, 137, 143] {
        for evidence in [EndEvidence::None, EndEvidence::RuntimeReport] {
            let context = format!("no_report evidence={evidence:?}");
            rows.push(row(
                "offrig",
                code,
                &context,
                classify_offrig(code, evidence, None, AttemptContext::default()),
            ));
        }
    }
    let launched = AttemptContext {
        launch_confirmed: true,
        ..Default::default()
    };
    let cancel = AttemptContext {
        launch_confirmed: true,
        cancel_requested: true,
        deadline_kill: false,
    };
    let deadline = AttemptContext {
        launch_confirmed: true,
        cancel_requested: false,
        deadline_kill: true,
    };
    let before = AttemptContext::default();
    let cases: Vec<(&str, u8, RunReport, AttemptContext)> = vec![
        ("clean_exit", 0, report(None, Some(0), None), launched),
        ("exit_code_1", 1, report(None, Some(1), None), launched),
        (
            "write_back_conflict_command_exit_0",
            124,
            report(Some("writeback_conflict"), Some(0), None),
            launched,
        ),
        (
            "write_back_conflict_command_exit_3",
            124,
            report(Some("writeback_conflict"), Some(3), None),
            launched,
        ),
        (
            "write_back_conflict_no_exit",
            124,
            report(Some("writeback_conflict"), None, None),
            launched,
        ),
        (
            "command_own_exit_124",
            124,
            report(None, Some(124), None),
            launched,
        ),
        (
            "offrig_error_before_launch",
            125,
            report(Some("sync_error"), None, None),
            before,
        ),
        (
            "offrig_error_after_launch",
            125,
            report(Some("sync_error"), None, None),
            launched,
        ),
        (
            "command_own_exit_125",
            125,
            report(None, Some(125), None),
            launched,
        ),
        (
            "offrig_125_unexplained",
            125,
            report(None, None, None),
            launched,
        ),
        (
            "command_not_executable",
            126,
            report(Some("command_not_executable"), None, None),
            launched,
        ),
        (
            "command_not_found",
            127,
            report(Some("command_not_found"), None, None),
            launched,
        ),
        (
            "command_own_exit_126",
            126,
            report(None, Some(126), None),
            launched,
        ),
        (
            "interrupt_after_cancel_request",
            130,
            report(None, None, Some(2)),
            cancel,
        ),
        (
            "interrupt_without_cancel_request",
            130,
            report(None, None, Some(2)),
            launched,
        ),
        (
            "terminate_after_cancel_request",
            143,
            report(None, None, Some(15)),
            cancel,
        ),
        (
            "terminate_without_cancel_request",
            143,
            report(None, None, Some(15)),
            launched,
        ),
        (
            "command_own_exit_130",
            130,
            report(None, Some(130), None),
            cancel,
        ),
        (
            "kill_after_deadline",
            137,
            report(None, None, Some(9)),
            deadline,
        ),
        (
            "kill_without_deadline",
            137,
            report(None, None, Some(9)),
            launched,
        ),
        (
            "command_own_exit_137",
            137,
            report(None, Some(137), None),
            deadline,
        ),
        (
            "exit_code_disagrees_with_report",
            3,
            report(None, Some(0), None),
            launched,
        ),
    ];
    for (name, code, report, ctx) in cases {
        let context = format!("report={name} evidence=RuntimeReport");
        rows.push(row(
            "offrig",
            code,
            &context,
            classify_offrig(code, EndEvidence::RuntimeReport, Some(&report), ctx),
        ));
    }
    rows.push(row(
        "offrig",
        0,
        "report=clean_exit evidence=LocalChildReaped",
        classify_offrig(
            0,
            EndEvidence::LocalChildReaped,
            Some(&report(None, Some(0), None)),
            launched,
        ),
    ));
    rows.join("\n") + "\n"
}

#[test]
fn the_exit_code_table_matches_its_golden_file() {
    let path = concat!(env!("CARGO_MANIFEST_DIR"), "/tests/golden/outcome-map.csv");
    let golden =
        std::fs::read_to_string(path).unwrap_or_else(|_| panic!("golden file missing: {path}"));
    assert_eq!(table(), golden);
}

#[test]
fn every_depot_code_has_one_answer_and_none_of_them_is_a_verdict() {
    for code in 0..=255u8 {
        for launched in [false, true] {
            let a = classify_depot_code(code, launched);
            assert_eq!(a, classify_depot_code(code, launched));
            match a {
                Some(c) => {
                    assert!(
                        DEPOT_WRAPPER_CODES.contains(&code),
                        "{code} is not a wrapper code"
                    );
                    assert!(
                        matches!(c.class, OutcomeClass::Rejected | OutcomeClass::Unknown),
                        "{code} gave {:?}",
                        c.class
                    );
                    assert_eq!(c.class == OutcomeClass::Unknown, c.unknown_reason.is_some());
                    if launched {
                        assert_eq!(
                            c.class,
                            OutcomeClass::Unknown,
                            "code {code} after a confirmed launch"
                        );
                    }
                }
                None => assert!(!DEPOT_WRAPPER_CODES.contains(&code) || code == 209),
            }
        }
    }
    assert!(classify_depot_code(209, false).is_none());
    assert_eq!(
        classify_depot_code(202, false).unwrap().class,
        OutcomeClass::Unknown
    );
}

#[test]
fn the_depot_structured_outcomes_map_one_to_one() {
    let expect = [
        ("succeeded", OutcomeClass::Succeeded),
        ("command_failed", OutcomeClass::CommandFailed),
        ("cancelled", OutcomeClass::Cancelled),
        ("timed_out", OutcomeClass::TimedOut),
        ("infrastructure_failed", OutcomeClass::InfrastructureFailed),
        ("unschedulable", OutcomeClass::Rejected),
        ("unknown", OutcomeClass::Unknown),
    ];
    for (kind, class) in expect {
        assert_eq!(classify_depot_outcome(kind).class, class, "{kind}");
    }
    let odd = classify_depot_outcome("a_kind_from_a_newer_depot");
    assert_eq!(odd.class, OutcomeClass::Unknown);
    assert_eq!(odd.unknown_reason, Some(UnknownReason::ImportedUnknown));
}

#[test]
fn offrig_codes_never_turn_ambiguity_into_success_or_failure() {
    let errors = [
        None,
        Some("x"),
        Some("writeback_conflict"),
        Some("command_not_found"),
    ];
    let contexts: Vec<AttemptContext> = (0..8)
        .map(|bits| AttemptContext {
            launch_confirmed: bits & 1 != 0,
            cancel_requested: bits & 2 != 0,
            deadline_kill: bits & 4 != 0,
        })
        .collect();
    let mut checked = 0u64;
    for code in 0..=255u8 {
        let reserved = OFFRIG_RESERVED_CODES.contains(&code);
        for evidence in EVIDENCE {
            let strong = matches!(
                evidence,
                EndEvidence::RuntimeReport | EndEvidence::RemoteAck
            );
            for ctx in &contexts {
                let bare = classify_offrig(code, evidence, None, *ctx);
                if reserved {
                    assert_eq!(bare.class, OutcomeClass::Unknown, "bare {code}");
                    assert_eq!(
                        bare.unknown_reason,
                        Some(UnknownReason::AmbiguousReservedCode)
                    );
                }
                let mut all = vec![bare];
                for error in errors {
                    for exit in [None, Some(0), Some(i32::from(code)), Some(1)] {
                        for signal in [None, Some(9)] {
                            let r = report(error, exit, signal);
                            all.push(classify_offrig(code, evidence, Some(&r), *ctx));
                            checked += 1;
                            let got = *all.last().unwrap();
                            if got.class == OutcomeClass::Succeeded {
                                assert!(strong, "success on weak evidence, code {code}");
                                assert!(
                                    code == 0
                                        || (code == 124
                                            && got.write_back == Some(WriteBack::Conflict))
                                );
                                assert!(
                                    matches!(exit, None | Some(0)),
                                    "success against a report that says exit {exit:?}"
                                );
                            }
                        }
                    }
                }
                for got in all {
                    assert_eq!(
                        got.class == OutcomeClass::Unknown,
                        got.unknown_reason.is_some()
                    );
                    if !matches!(got.class, OutcomeClass::Rejected | OutcomeClass::Unknown) {
                        assert!(strong, "{:?} on weak evidence, code {code}", got.class);
                    }
                    if matches!(code, 125 | 126 | 127 | 130 | 137 | 143) {
                        assert_ne!(got.class, OutcomeClass::Succeeded);
                    }
                }
            }
        }
    }
    assert!(checked > 100_000);
}

#[test]
fn the_receipt_rules_refuse_what_a_bare_code_cannot_prove() {
    let ok = |class, evidence, exit, signal, target| {
        outcome(class, evidence, exit, signal).validate(target, true)
    };
    use EndEvidence as E;
    use OutcomeClass as C;
    use TargetKind as T;
    assert!(ok(C::Succeeded, E::RuntimeReport, Some(0), None, T::Offrig).is_ok());
    assert!(ok(C::Succeeded, E::None, Some(0), None, T::Local).is_err());
    assert!(ok(C::Succeeded, E::LocalChildReaped, Some(0), None, T::Local).is_ok());
    assert!(ok(C::Succeeded, E::LocalChildReaped, Some(0), None, T::Offrig).is_err());
    assert!(ok(C::Succeeded, E::RuntimeReport, Some(1), None, T::Local).is_err());
    assert!(ok(C::Succeeded, E::RuntimeReport, Some(0), Some(9), T::Local).is_err());
    assert!(ok(C::Succeeded, E::Unrecognized, Some(0), None, T::Local).is_err());
    assert!(ok(C::CommandFailed, E::RuntimeReport, Some(0), None, T::Local).is_err());
    assert!(ok(C::CommandFailed, E::RuntimeReport, None, Some(9), T::Local).is_ok());
    assert!(ok(C::Cancelled, E::None, None, None, T::Local).is_err());
    assert!(ok(C::Rejected, E::None, None, None, T::Local).is_err());
    assert!(outcome(C::Rejected, E::None, None, None)
        .validate(T::Local, false)
        .is_ok());
    assert!(outcome(C::Rejected, E::None, Some(1), None)
        .validate(T::Local, false)
        .is_err());
    assert!(ok(C::Unknown, E::None, None, None, T::Local).is_ok());
    let mut no_reason = outcome(C::Unknown, E::None, None, None);
    no_reason.unknown_reason = None;
    assert!(no_reason.validate(T::Local, true).is_err());
    let mut stray = outcome(C::Succeeded, E::RuntimeReport, Some(0), None);
    stray.unknown_reason = Some(UnknownReason::CrashRecovery);
    assert!(stray.validate(T::Local, true).is_err());
    let mut missing_artifact = succeeded();
    missing_artifact.artifacts.missing = vec!["out.bin".into()];
    assert!(missing_artifact.validate(T::Local, true).is_err());
    let mut backwards = succeeded();
    backwards.started_ms = Some(10);
    backwards.ended_ms = Some(5);
    assert!(backwards.validate(T::Local, true).is_err());
}

#[test]
#[ignore]
fn print_table() {
    print!("=== outcome-map.csv\n{}=== end\n", table());
}
