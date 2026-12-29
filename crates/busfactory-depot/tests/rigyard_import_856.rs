#[path = "common/fleet_rig.rs"]
mod fleet_rig;

use std::collections::BTreeMap;
use std::path::Path;

use busfactory_depot_core::outcome::{exit, OutcomeKind};
use busfactory_depot_core::{PassengerState, TicketId};
use busfactory_rigyard_journal::classify::{classify_depot_outcome, DEPOT_WRAPPER_CODES};
use busfactory_rigyard_journal::import::ImportReport;
use busfactory_rigyard_journal::schema::{JobPhase, OutcomeClass};
use busfactory_rigyard_journal::{Error, Journal};
use fleet_rig::{alice, fleet, size};
use rusqlite::Connection;

fn expected_class(kind: OutcomeKind) -> OutcomeClass {
    match kind {
        OutcomeKind::Succeeded => OutcomeClass::Succeeded,
        OutcomeKind::CommandFailed => OutcomeClass::CommandFailed,
        OutcomeKind::Cancelled => OutcomeClass::Cancelled,
        OutcomeKind::TimedOut => OutcomeClass::TimedOut,
        OutcomeKind::InfrastructureFailed => OutcomeClass::InfrastructureFailed,
        OutcomeKind::Unschedulable => OutcomeClass::Rejected,
        OutcomeKind::Unknown => OutcomeClass::Unknown,
    }
}

fn states(path: &Path) -> BTreeMap<String, u32> {
    let db = Connection::open(path).unwrap();
    let mut statement = db
        .prepare("SELECT state, COUNT(*) FROM trips GROUP BY state")
        .unwrap();
    statement
        .query_map([], |r| Ok((r.get::<_, String>(0)?, r.get::<_, u32>(1)?)))
        .unwrap()
        .map(Result::unwrap)
        .collect()
}

fn pretty(report: &ImportReport) -> String {
    format!("{}\n", serde_json::to_string_pretty(report).unwrap())
}

#[test]
fn the_depot_codes_and_kinds_the_mapping_knows_are_the_ones_depot_has() {
    assert_eq!(
        DEPOT_WRAPPER_CODES,
        [
            exit::VALIDATION,
            exit::TRANSPORT,
            exit::CANCELLED,
            exit::TIMED_OUT,
            exit::INFRASTRUCTURE,
            exit::UNSCHEDULABLE,
            exit::UNKNOWN,
            exit::NOT_BUILT,
            exit::WAIT_EXPIRED,
            exit::NO_SESSION,
            exit::SESSION_BUSY,
            exit::SESSION_REFUSED,
        ]
    );
    for kind in [
        OutcomeKind::Succeeded,
        OutcomeKind::CommandFailed,
        OutcomeKind::Cancelled,
        OutcomeKind::TimedOut,
        OutcomeKind::InfrastructureFailed,
        OutcomeKind::Unschedulable,
        OutcomeKind::Unknown,
    ] {
        let name = serde_json::to_value(kind).unwrap();
        assert_eq!(
            classify_depot_outcome(name.as_str().unwrap()).class,
            expected_class(kind),
            "{name}"
        );
    }
}

#[tokio::test]
async fn a_journal_filled_through_the_fake_backend_imports_with_counts_in_and_out() {
    let rig = fleet(&[
        ("bus-a", size(4, 8)),
        ("bus-b", size(4, 8)),
        ("bus-c", size(4, 8)),
    ]);
    let ids: Vec<TicketId> = (1..=6).map(|n| rig.submit(&format!("k{n}"), 4)).collect();
    rig.tick().await;
    rig.finish(ids[0]).await;
    rig.backend.finish(
        &busfactory_depot_core::backend::service_name("local", ids[1], 1),
        3,
    );
    rig.tick().await;
    rig.coordinator.cancel(&alice(), ids[5]).unwrap();
    rig.tick().await;
    rig.submit("k7", 4);
    rig.tick().await;

    let depot_path = rig.dir.path().join("state/journal.sqlite");
    let edit = Connection::open(&depot_path).unwrap();
    edit.execute(
        "UPDATE trips SET state = 'outcome_unknown' WHERE ticket_id = ?1",
        [ids[2].to_string()],
    )
    .unwrap();
    edit.execute(
        "UPDATE trips SET state = 'cancel_requested' WHERE ticket_id = ?1",
        [ids[3].to_string()],
    )
    .unwrap();
    let before = states(&depot_path);

    let dir = tempfile::tempdir().unwrap();
    let mut journal = Journal::open(&dir.path().join("rigyard.sqlite")).unwrap();
    let report = journal.import_depot(&depot_path, 5_000_000).unwrap();

    let trips: u32 = before.values().sum();
    let without_attempt: u32 = ["staging", "queued"]
        .iter()
        .filter_map(|s| before.get(*s))
        .sum();
    assert_eq!(report.passengers_in, 7);
    assert_eq!(report.trips_in, trips);
    assert_eq!(report.trips_by_state, before);
    assert_eq!(report.jobs_out, 7);
    assert_eq!(report.attempts_out, trips - without_attempt);
    assert_eq!(report.receipts_out, report.attempts_out);
    assert_eq!(
        report.receipts_by_class.values().sum::<u32>(),
        report.attempts_out
    );
    assert_eq!(report.already_imported, 0);
    assert!(report.refused.is_empty(), "{:?}", report.refused);
    assert!(report.not_imported_rows["events"] > 0);
    assert!(report.not_imported_rows.contains_key("cache_keys"));

    let tally = journal.tally().unwrap();
    assert_eq!(
        (tally.jobs, tally.attempts, tally.receipts),
        (report.jobs_out, report.attempts_out, report.receipts_out)
    );
    assert_eq!(tally.by_class, report.receipts_by_class);
    assert_eq!(report.receipts_by_class["unknown"], tally.held);
    assert!(journal.check().unwrap().is_empty());

    let again = journal.import_depot(&depot_path, 5_000_001).unwrap();
    assert_eq!(
        (again.already_imported, again.jobs_out, again.attempts_out),
        (7, 0, 0)
    );
    assert_eq!(journal.tally().unwrap(), tally);

    let golden = concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/tests/golden/rigyard_import_856.json"
    );
    assert_eq!(
        pretty(&report),
        std::fs::read_to_string(golden).unwrap_or_else(|_| panic!(
            "golden file missing: {golden}\n=== report\n{}=== end",
            pretty(&report)
        )),
        "{}",
        pretty(&report)
    );
}

#[tokio::test]
async fn every_depot_state_has_a_defined_treatment() {
    let rig = fleet(&[("bus-a", size(4, 8))]);
    let depot_path = rig.dir.path().join("state/journal.sqlite");
    let db = Connection::open(&depot_path).unwrap();
    for (n, state) in PassengerState::ALL.iter().enumerate() {
        let passenger = format!("00000000-0000-7000-8000-{n:012}");
        let trip = format!("00000000-0000-7001-8000-{n:012}");
        let kind = match state.as_str() {
            "succeeded" => Some(("succeeded", 0)),
            "failed" => Some(("command_failed", 1)),
            "cancelled" => Some(("cancelled", -1)),
            "timed_out" => Some(("timed_out", -1)),
            "infrastructure_failed" => Some(("infrastructure_failed", -1)),
            "unschedulable" => Some(("unschedulable", -1)),
            _ => None,
        };
        let outcome = kind.map(|(kind, code)| {
            if code >= 0 {
                format!(r#"{{"outcome":"{kind}","command_exit_code":{code},"error_code":null,"oom":"none"}}"#)
            } else {
                format!(r#"{{"outcome":"{kind}","command_exit_code":null,"error_code":null,"oom":"none"}}"#)
            }
        });
        db.execute(
            "INSERT INTO passengers (id, principal, idempotency_key, request, trip_id, created_ms) VALUES (?1, 'alice', ?2, ?3, ?4, 1000)",
            rusqlite::params![
                passenger,
                format!("synthetic-{n}"),
                r#"{"argv":["true"],"image":"rust","resources":{"nano_cpus":1000000000,"memory_bytes":1073741824},"execution_timeout_seconds":60,"idempotency_key":"x"}"#,
                trip
            ],
        )
        .unwrap();
        db.execute(
            "INSERT INTO trips (id, ticket_id, number, state, created_ms, updated_ms, outcome) VALUES (?1, ?2, 1, ?3, 1000, 2000, ?4)",
            rusqlite::params![trip, passenger, state.as_str(), outcome],
        )
        .unwrap();
    }
    let dir = tempfile::tempdir().unwrap();
    let mut journal = Journal::open(&dir.path().join("rigyard.sqlite")).unwrap();
    let report = journal.import_depot(&depot_path, 5_000_000).unwrap();
    assert_eq!(
        (report.passengers_in, report.jobs_out, report.trips_in),
        (15, 15, 15)
    );
    assert_eq!(report.attempts_out, 13);
    assert_eq!(report.downgraded_to_unknown, 0);
    let by_class = &report.receipts_by_class;
    let count = |class: OutcomeClass| by_class.get(class.as_str()).copied().unwrap_or(0);
    assert_eq!(count(OutcomeClass::Unknown), 7);
    for class in [
        OutcomeClass::Succeeded,
        OutcomeClass::CommandFailed,
        OutcomeClass::Cancelled,
        OutcomeClass::TimedOut,
        OutcomeClass::InfrastructureFailed,
        OutcomeClass::Rejected,
    ] {
        assert_eq!(count(class), 1, "{class:?}");
    }
    let held = journal.held_jobs().unwrap();
    assert_eq!(held.len(), 7);
    for job in held {
        let status = journal.status(job).unwrap();
        assert_eq!(
            (status.phase, status.last_class),
            (JobPhase::Held, Some(OutcomeClass::Unknown))
        );
        let imported = journal.job(job).unwrap().unwrap();
        assert!(imported
            .imported_from
            .as_deref()
            .unwrap()
            .starts_with("depot:"));
        assert!(imported.env.iter().all(|e| e.redacted && e.value.is_none()));
        assert!(matches!(
            journal.record_intent(
                job,
                uuid::Uuid::now_v7(),
                &busfactory_rigyard_journal::schema::DispatchIntent {
                    recorded_ms: 1,
                    target: busfactory_rigyard_journal::schema::Target {
                        kind: busfactory_rigyard_journal::schema::TargetKind::Local,
                        name: "x".into(),
                        arch: None,
                        id: None,
                    },
                    reservation_id: None,
                    host_limit: None,
                }
            ),
            Err(Error::State(_))
        ));
    }
    let cancels: u32 = Connection::open(dir.path().join("rigyard.sqlite"))
        .unwrap()
        .query_row("SELECT COUNT(*) FROM cancels", [], |r| r.get(0))
        .unwrap();
    assert_eq!(cancels, 1);
    assert!(journal.check().unwrap().is_empty());
}

#[test]
fn only_baseline_100_is_read_and_nothing_is_written_to_the_depot_file() {
    let dir = tempfile::tempdir().unwrap();
    let other = dir.path().join("other.sqlite");
    let db = Connection::open(&other).unwrap();
    db.pragma_update(None, "user_version", 99).unwrap();
    drop(db);
    let mut journal = Journal::open(&dir.path().join("rigyard.sqlite")).unwrap();
    assert!(matches!(
        journal.import_depot(&other, 1),
        Err(Error::State(_))
    ));
    assert!(journal
        .import_depot(&dir.path().join("missing.sqlite"), 1)
        .is_err());
    assert!(!dir.path().join("missing.sqlite").exists());
}
