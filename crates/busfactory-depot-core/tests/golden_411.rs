//! #411: the wire shapes, pinned as JSON files. A change here is an API change.
//! `DEPOT_BLESS=1` rewrites the files; read the diff before committing it.

use std::fmt::Debug;
use std::path::PathBuf;

use busfactory_depot_core::api::{
    BusesResponse, ListPage, LogPage, ParcelInfo, RetryResponse, SubmitResponse, WaitResponse,
};
use busfactory_depot_core::luggage::{EntryKind, LuggageManifest, ManifestEntry};
use busfactory_depot_core::report::{
    FinalReport, LogAck, LogChunk, LogStream, PassengerManifest, Termination,
};
use busfactory_depot_core::{
    Arch, Availability, BusInfo, DepotError, ErrorCode, OomEvidence, OutcomeKind, ParcelPattern,
    PassengerOutcome, PassengerRequest, PassengerState, PassengerStatus, Platform, Priority,
    ResourceRequest, TicketId, TripId, TripStatus,
};
use serde::de::DeserializeOwned;
use serde::Serialize;

fn golden<T: Serialize + DeserializeOwned + PartialEq + Debug>(name: &str, value: &T) {
    let path = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("tests/golden")
        .join(format!("{name}.json"));
    let text = serde_json::to_string_pretty(value).unwrap() + "\n";
    if std::env::var_os("DEPOT_BLESS").is_some() {
        std::fs::write(&path, &text).unwrap();
    }
    let on_disk =
        std::fs::read_to_string(&path).unwrap_or_else(|e| panic!("{}: {e}", path.display()));
    assert_eq!(text, on_disk, "{name} changed on the wire");
    assert_eq!(
        &serde_json::from_str::<T>(&on_disk).unwrap(),
        value,
        "{name} does not read back"
    );
}

fn ticket_id() -> TicketId {
    "019a0000000070008000000000000001".parse().unwrap()
}

fn trip_id() -> TripId {
    "019a0000000070008000000000000002".parse().unwrap()
}

fn request() -> PassengerRequest {
    PassengerRequest {
        argv: vec!["cargo".into(), "test".into()],
        cwd: ".".into(),
        image: "rust".into(),
        resources: ResourceRequest {
            nano_cpus: 2_500_000_000,
            memory_bytes: 4 << 30,
        },
        platform: Platform { arch: Arch::Amd64 },
        queue_timeout_seconds: Some(600),
        execution_timeout_seconds: 1800,
        pids_limit: 1024,
        env: [("CARGO_TERM_COLOR".to_string(), "never".to_string())].into(),
        parcels: vec![ParcelPattern {
            glob: "target/release/app".into(),
            required: true,
        }],
        idempotency_key: "key-1".into(),
        luggage: Some("a".repeat(64)),
        extra_luggage: Default::default(),
        profile: Some("unit-test".into()),
        project: Some("demo".into()),
        driver: None,
        priority: Priority::Normal,
        disk_bytes: None,
        requires: Vec::new(),
        gpus: 0,
        retries: 0,
        retry_on_timeout: false,
        cache_key: None,
        pr: None,
        repo: None,
        cache_reset: false,
        estimate_seconds: None,
        alternatives: Vec::new(),
        reserve_memory_bytes: None,
        class: None,
        submitter: None,
        group: None,
        queue: None,
    }
}

fn status() -> PassengerStatus {
    PassengerStatus {
        git_repo: None,
        id: ticket_id(),
        state: PassengerState::Failed,
        reason: None,
        trip: TripStatus {
            id: trip_id(),
            number: 1,
            state: PassengerState::Failed,
            bus_id: Some("bus-1".into()),
            created_at_ms: 1000,
            started_at_ms: Some(2000),
            finished_at_ms: Some(3000),
            freed_bytes: None,
            leftover_note: None,
            cache_start: None,
            reserved_memory_bytes: None,
            last_borrower_at_ms: None,
            outcome: Some(PassengerOutcome {
                outcome: OutcomeKind::CommandFailed,
                command_exit_code: Some(101),
                error_code: None,
                message: None,
                oom: OomEvidence::None,
            }),
            cpu_usec: None,
            peak_memory_bytes: None,
            peak_anon_bytes: None,
        },
        request: request(),
        principal: "local".into(),
        created_at_ms: 1000,
        updated_at_ms: 3000,
        hint: None,
        placement: None,
        estimate: None,
        estimate_seconds: None,
        estimate_source: None,
        submitter: None,
        group: None,
        queue: None,
        target: None,
    }
}

fn parcel() -> ParcelInfo {
    ParcelInfo {
        id: "1".into(),
        name: "target/release/app".into(),
        size: 3,
        sha256: "b".repeat(64),
    }
}

fn chunk() -> LogChunk {
    LogChunk {
        seq: 1,
        stream: LogStream::Stderr,
        data: "warning\n".into(),
        at_ms: 2500,
    }
}

#[test]
fn passenger_request_and_status() {
    golden("passenger_request", &request());
    golden("passenger_status", &status());
}

#[test]
fn api_bodies() {
    golden(
        "submit_response",
        &SubmitResponse {
            ticket_id: ticket_id(),
            trip_id: trip_id(),
            state: PassengerState::Queued,
            luggage: None,
            deduplicated: false,
            hint: None,
        },
    );
    golden(
        "list_page",
        &ListPage {
            passengers: vec![status()],
            next_cursor: Some(ticket_id()),
            observed_at_ms: 4000,
            buses: Vec::new(),
        },
    );
    golden(
        "wait_response",
        &WaitResponse {
            passenger: status(),
            terminal: true,
        },
    );
    golden(
        "log_page",
        &LogPage {
            chunks: vec![chunk()],
            next_cursor: 1,
            eof: true,
            truncated: false,
            purged_by: None,
        },
    );
    golden(
        "retry_response",
        &RetryResponse {
            ticket_id: ticket_id(),
            trip_id: trip_id(),
            trip_number: 2,
            previous_trip_id: trip_id(),
            previous_outcome_unknown: true,
        },
    );
    golden(
        "buses_response",
        &BusesResponse {
            buses: vec![BusInfo {
                id: "bus-1".into(),
                hostname: "dev-01".into(),
                platform: Platform::default(),
                eligible: true,
                ineligible_reasons: Vec::new(),
                availability: Availability::Ready,
                total: ResourceRequest {
                    nano_cpus: 16_000_000_000,
                    memory_bytes: 64 << 30,
                },
                reserved: None,
                observed_at_ms: 4000,
                host: None,
                availability_reason: None,
                disk: None,
                labels: Vec::new(),
                exclusive: Vec::new(),
                hardware: None,
                engine: None,
                declared: None,
                gpus: Default::default(),
                guard: None,
                held_back: None,
                hosts_coordinator: false,
                driver: None,
                disk_note: None,
                disk_cache_bytes: None,
                queues: vec![
                    busfactory_depot_core::bus::BusQueue {
                        queue: "default".into(),
                        standing: busfactory_depot_core::api::Standing::Lent,
                        lent_by: Some("bench".into()),
                    },
                    busfactory_depot_core::bus::BusQueue {
                        queue: "bench".into(),
                        standing: busfactory_depot_core::api::Standing::Member,
                        lent_by: None,
                    },
                ],
                lent_to: vec!["default".into()],
                load: None,
            }],
            observed_at_ms: 4000,
            backend_healthy: false,
            backend_error: Some("manager unreachable".into()),
            ..BusesResponse::default()
        },
    );
    let mut error = DepotError::new(ErrorCode::ManagerUnavailable, "manager unreachable");
    error.correlation_id = Some("c-1".into());
    golden("error", &error);
}

#[test]
fn runner_protocol_and_luggage() {
    golden(
        "runner_manifest",
        &PassengerManifest {
            ticket_id: ticket_id(),
            trip_id: trip_id(),
            argv: request().argv,
            cwd: ".".into(),
            env: request().env,
            luggage: request().luggage,
            extra_luggage: Default::default(),
            execution_timeout_seconds: 1800,
            parcels: request().parcels,
            max_log_bytes: 32 << 20,
            max_parcel_bytes: 1 << 30,
            report_retry_seconds: 1800,
            max_memory_stall_seconds: None,
        },
    );
    golden("log_ack", &LogAck { stored_seq: 7 });
    golden("log_chunk", &chunk());
    golden(
        "final_report",
        &FinalReport {
            ticket_id: ticket_id(),
            trip_id: trip_id(),
            termination: Termination::Exited,
            command_exit_code: Some(0),
            signal: None,
            started_at_ms: 2000,
            finished_at_ms: 3000,
            last_log_seq: 1,
            logs_truncated: false,
            parcels: vec![parcel()],
            parcel_counts: Vec::new(),
            missing_parcels: Vec::new(),
            oom_killed: false,
            peak_memory_bytes: None,
            peak_anon_bytes: None,
            cpu_usec: None,
            memory_stall_percent: None,
            refault_bytes: None,
            message: None,
            collection_error: None,
            cache: None,
            keep: None,
        },
    );
    let manifest = LuggageManifest::new(vec![
        ManifestEntry {
            path: "src/main.rs".into(),
            kind: EntryKind::File {
                size: 12,
                sha256: "c".repeat(64),
                executable: false,
            },
        },
        ManifestEntry {
            path: "link".into(),
            kind: EntryKind::Symlink {
                target: "src/main.rs".into(),
            },
        },
    ]);
    assert_eq!(manifest.entries[0].path, "link", "sorted by path");
    assert_eq!(manifest.total_bytes(), 12);
    golden("luggage_manifest", &manifest);
}

#[test]
fn every_state_and_error_code_keeps_its_name() {
    golden("passenger_states", &PassengerState::ALL.to_vec());
    for state in PassengerState::ALL {
        assert_eq!(serde_json::to_value(state).unwrap(), state.as_str());
    }
    assert_eq!(
        ErrorCode::IdempotencyConflict.as_str(),
        "idempotency_conflict"
    );
    assert_eq!(
        ErrorCode::RetryNeedsAcknowledge.as_str(),
        "retry_needs_acknowledge"
    );
}
