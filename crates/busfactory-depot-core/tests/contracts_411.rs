//! #411: the depot contracts. Resources convert exactly, bad input is refused with a message that
//! says what to do, the lifecycle only moves along its table, and the fakes obey the same rules.

use std::collections::BTreeMap;
use std::path::Path;
use std::sync::Arc;

use busfactory_depot_core::api::ListQuery;
use busfactory_depot_core::client::DepotClient;
use busfactory_depot_core::clock::FakeClock;
use busfactory_depot_core::config::{
    config_path, parse_duration_seconds, DepotConfig, PassengerSpec,
};
use busfactory_depot_core::driver::{
    service_name, Driver, DriverErrorKind, Launch, PendingReason, TaskState, MAX_FLEET_NAME,
    MAX_TRIPS,
};
use busfactory_depot_core::fake::FakeDriver;
use busfactory_depot_core::fake_client::FakeClient;
use busfactory_depot_core::report::LogStream;
use busfactory_depot_core::resources::{format_bytes, format_cpu, parse_bytes, parse_cpu};
use busfactory_depot_core::{
    ErrorCode, OomEvidence, OutcomeKind, ParcelPattern, PassengerOutcome, PassengerRequest,
    PassengerState, ResourceRequest, TicketId, TripId,
};

const GIB: u64 = 1 << 30;

fn spec(argv: &[&str]) -> PassengerSpec {
    PassengerSpec {
        argv: argv.iter().map(|s| s.to_string()).collect(),
        profile: Some("unit-test".into()),
        ..PassengerSpec::default()
    }
}

fn request() -> PassengerRequest {
    DepotConfig::default()
        .request(spec(&["cargo", "test"]))
        .unwrap()
}

fn code<T: std::fmt::Debug>(r: Result<T, busfactory_depot_core::DepotError>) -> ErrorCode {
    r.unwrap_err().code
}

#[test]
fn cpu_and_memory_convert_exactly_or_not_at_all() {
    assert_eq!(parse_cpu("2.5").unwrap(), 2_500_000_000);
    assert_eq!(parse_cpu("4").unwrap(), 4_000_000_000);
    assert_eq!(parse_cpu("0.000000001").unwrap(), 1);
    assert_eq!(parse_bytes("4GiB").unwrap(), 4 * GIB);
    assert_eq!(parse_bytes("1.5GiB").unwrap(), 3 * GIB / 2);
    assert_eq!(parse_bytes("512MiB").unwrap(), 512 << 20);
    assert_eq!(parse_bytes("1048576").unwrap(), 1 << 20);
    for bad in [
        "0",
        "0.0",
        "-1",
        "+1",
        "1e3",
        "inf",
        "NaN",
        "",
        ".5",
        "2.",
        "0.0000000001",
        "99999999999",
    ] {
        assert_eq!(
            code(parse_cpu(bad)),
            ErrorCode::InvalidResourceRequest,
            "cpu {bad:?}"
        );
    }
    // Decimal units are refused rather than guessed at, and so is a fraction of a byte.
    for bad in ["4GB", "4g", "0MiB", "GiB", "-1GiB", "0.3B", "99999999TiB"] {
        assert_eq!(
            code(parse_bytes(bad)),
            ErrorCode::InvalidResourceRequest,
            "memory {bad:?}"
        );
    }
    assert_eq!(format_cpu(2_500_000_000), "2.5");
    assert_eq!(format_cpu(4_000_000_000), "4");
    assert_eq!(format_bytes(1536 << 20), "1536MiB");
    assert_eq!(
        code(ResourceRequest::parse("1", "1MiB")),
        ErrorCode::InvalidResourceRequest
    );
}

#[test]
fn the_operator_cap_is_enforced_per_dimension() {
    let cap = ResourceRequest::parse("8", "16GiB").unwrap();
    ResourceRequest::parse("8", "16GiB")
        .unwrap()
        .check_cap(&cap)
        .unwrap();
    let e = ResourceRequest::parse("8.5", "1GiB")
        .unwrap()
        .check_cap(&cap)
        .unwrap_err();
    assert_eq!(e.code, ErrorCode::ResourceCapExceeded);
    assert!(e.message.contains("8.5") && e.message.contains('8'), "{e}");
    let e = ResourceRequest::parse("1", "17GiB")
        .unwrap()
        .check_cap(&cap)
        .unwrap_err();
    assert!(e.message.contains("17GiB"), "{e}");
}

#[test]
fn a_profile_fills_the_request_and_flags_win() {
    let config = DepotConfig::default();
    let r = config.request(spec(&["cargo", "test"])).unwrap();
    assert_eq!(r.resources, ResourceRequest::parse("2", "4GiB").unwrap());
    assert_eq!(
        (
            r.execution_timeout_seconds,
            r.image.as_str(),
            r.cwd.as_str()
        ),
        (1800, "rust", ".")
    );
    let r = config
        .request(PassengerSpec {
            cpu: Some("3".into()),
            execution_timeout_seconds: Some(60),
            ..spec(&["true"])
        })
        .unwrap();
    assert_eq!(r.resources, ResourceRequest::parse("3", "4GiB").unwrap());
    assert_eq!(r.execution_timeout_seconds, 60);
    // Without a profile both limits are needed: nothing runs unlimited.
    let e = config
        .request(PassengerSpec {
            profile: None,
            cpu: Some("1".into()),
            ..spec(&["true"])
        })
        .unwrap_err();
    assert_eq!(e.code, ErrorCode::InvalidResourceRequest);
    assert!(e.message.contains("--memory"), "{e}");
    let e = config
        .request(PassengerSpec {
            profile: Some("nope".into()),
            ..spec(&["true"])
        })
        .unwrap_err();
    assert_eq!(e.code, ErrorCode::UnknownProfile);
    assert!(e.message.contains("unit-test"), "{e}");
    // Two submissions without a key are two passengers.
    assert_ne!(request().idempotency_key, request().idempotency_key);
}

#[test]
fn invalid_requests_say_what_is_wrong() {
    type Break = fn(&mut PassengerRequest);
    let cases: [(ErrorCode, Break); 16] = [
        (ErrorCode::InvalidArgv, |r| r.argv.clear()),
        (ErrorCode::InvalidArgv, |r| r.argv = vec![String::new()]),
        (ErrorCode::InvalidArgv, |r| r.argv = vec!["a\0b".into()]),
        (ErrorCode::InvalidArgv, |r| {
            r.argv = vec!["x".repeat(70_000)]
        }),
        (ErrorCode::InvalidCwd, |r| r.cwd = "/etc".into()),
        (ErrorCode::InvalidCwd, |r| r.cwd = "a/../../b".into()),
        (ErrorCode::InvalidCwd, |r| r.cwd = String::new()),
        (ErrorCode::UnknownImageAlias, |r| {
            r.image = "registry.local/x:latest".into()
        }),
        (ErrorCode::InvalidResourceRequest, |r| {
            r.resources.nano_cpus = 0
        }),
        (ErrorCode::InvalidArgument, |r| {
            r.execution_timeout_seconds = 0
        }),
        (ErrorCode::InvalidArgument, |r| r.pids_limit = 0),
        (ErrorCode::InvalidArgument, |r| {
            r.env.insert("DEPOT_TOKEN".into(), "x".into());
        }),
        (ErrorCode::InvalidArgument, |r| {
            r.env.insert("A=B".into(), "x".into());
        }),
        (ErrorCode::InvalidArgument, |r| {
            r.parcels = vec![ParcelPattern {
                glob: "../secrets".into(),
                required: false,
            }]
        }),
        (ErrorCode::InvalidArgument, |r| {
            r.idempotency_key = "has space".into()
        }),
        (ErrorCode::LuggageInvalid, |r| {
            r.luggage = Some("abc".into())
        }),
    ];
    for (i, (want, break_it)) in cases.into_iter().enumerate() {
        let mut r = request();
        break_it(&mut r);
        let e = r.check().unwrap_err();
        assert_eq!(e.code, want, "case {i}: {e}");
        assert!(!e.message.is_empty() && !e.retryable);
    }
    // Shell metacharacters are just argument bytes.
    let mut r = request();
    r.argv = vec!["echo".into(), "a b; rm -rf / $(x)".into()];
    r.check().unwrap();
}

#[test]
fn admission_needs_an_approved_image_and_stays_under_the_caps() {
    let text = format!(
        "[limits]\nmax_cpu = 2.5\nmax_memory = \"8GiB\"\nmax_execution_timeout_seconds = 3600\n[images.rust]\nreference = \"registry.local/depot-rust@sha256:{}\"\n",
        "a".repeat(64)
    );
    let config = DepotConfig::parse(&text).unwrap();
    assert!(config
        .admit(&request())
        .unwrap()
        .reference
        .starts_with("registry.local/"));
    let mut r = request();
    r.image = "bus".into();
    let e = config.admit(&r).unwrap_err();
    assert_eq!(e.code, ErrorCode::UnknownImageAlias);
    assert!(e.message.contains("rust"), "{e}");
    let mut r = request();
    r.resources.nano_cpus = 3_000_000_000;
    assert_eq!(code(config.admit(&r)), ErrorCode::ResourceCapExceeded);
    let mut r = request();
    r.execution_timeout_seconds = 3601;
    assert_eq!(code(config.admit(&r)), ErrorCode::ResourceCapExceeded);
    let mut r = request();
    r.platform.arch = busfactory_depot_core::Arch::Arm64;
    assert_eq!(code(config.admit(&r)), ErrorCode::InvalidArgument);
}

#[test]
fn a_bad_config_is_refused_with_the_key_that_is_wrong() {
    for (text, word) in [
        ("[fleet]\nname = \"Has Space\"", "fleet.name"),
        (
            "[fleet]\nname = \"a-fleet-name-far-too-long\"",
            "fleet.name",
        ),
        ("[fleet]\nnode_label = \"depot\"", "node_label"),
        (
            "[fleet]\nmax_outstanding_services = 0",
            "max_outstanding_services",
        ),
        ("[fleet]\nmax_servces = 4", "max_servces"),
        ("[server]\nlisten = \"0.0.0.0:8787\"", "tls_cert"),
        ("[server]\nlisten = \"localhost\"", "IP:PORT"),
        ("[server]\ntls_cert = \"c.pem\"", "tls_key"),
        ("[limits]\nmax_memory = \"64GB\"", "max_memory"),
        ("[limits]\nmax_luggage = \"big\"", "max_luggage"),
        ("[images.rust]\nreference = \"rust:latest\"", "sha256"),
        (
            "[profiles.huge]\ncpu = 64\nmemory = \"1GiB\"\nexecution_timeout_seconds = 1",
            "profiles.huge",
        ),
    ] {
        let e = DepotConfig::parse(text).unwrap_err();
        assert_eq!(e.code, ErrorCode::InvalidConfig, "{text}");
        assert!(e.message.contains(word), "{text}: {e}");
    }
    let e = DepotConfig::load(Some(Path::new("/nonexistent/depot.toml"))).unwrap_err();
    assert!(e.message.contains("/nonexistent/depot.toml"), "{e}");
    assert_eq!(DepotConfig::load(None).unwrap(), DepotConfig::default());
}

#[test]
fn the_flag_beats_the_variable_which_beats_the_default_file() {
    let home = tempfile::tempdir().unwrap();
    let (flag, env) = (Path::new("/f.toml"), Path::new("/e.toml"));
    assert_eq!(
        config_path(Some(flag), Some(env), Some(home.path())).unwrap(),
        flag
    );
    assert_eq!(
        config_path(None, Some(env), Some(home.path())).unwrap(),
        env
    );
    assert_eq!(config_path(None, None, Some(home.path())), None);
    let file = home.path().join("depot/config.toml");
    std::fs::create_dir_all(file.parent().unwrap()).unwrap();
    std::fs::write(&file, "[fleet]\nname = \"lab\"\n").unwrap();
    assert_eq!(
        config_path(None, Some(Path::new("")), Some(home.path())).unwrap(),
        file
    );
    assert_eq!(DepotConfig::load(Some(&file)).unwrap().fleet.name, "lab");
}

#[test]
fn durations() {
    for (text, want) in [("90", 90), ("45s", 45), ("30m", 1800), ("2h", 7200)] {
        assert_eq!(parse_duration_seconds(text).unwrap(), want);
    }
    for bad in ["", "m", "-1s", "+1s", "1.5h", "1d"] {
        assert_eq!(
            code(parse_duration_seconds(bad)),
            ErrorCode::InvalidArgument,
            "{bad:?}"
        );
    }
}

#[test]
fn the_lifecycle_moves_only_along_the_table() {
    use PassengerState as S;
    for from in S::ALL {
        for to in S::ALL {
            if from.is_terminal() || from == to {
                assert!(!from.can_become(to), "{from:?} -> {to:?}");
            }
        }
        // No false success: a result only comes out of collecting.
        for end in [S::Succeeded, S::Failed] {
            assert_eq!(
                from.can_become(end),
                from == S::Collecting,
                "{from:?} -> {end:?}"
            );
        }
        if !from.is_terminal() {
            for any in [S::TimedOut, S::InfrastructureFailed] {
                assert!(from.can_become(any), "{from:?} -> {any:?}");
            }
        }
        // Nothing goes back to the queue: a retry is a new trip.
        assert_eq!(from.can_become(S::Queued), from == S::Staging);
        assert_eq!(from.as_str().parse::<S>().unwrap(), from);
    }
    // Staging is never dispatched directly.
    assert!(!S::Staging.can_become(S::Submitted));
    // A task can finish between two polls.
    assert!(S::Submitted.can_become(S::Collecting));
    assert!(S::CancelRequested.can_become(S::Cancelled));
    assert!(
        !S::Running.can_become(S::Cancelled),
        "cancelled only after cancel_requested or reconciliation"
    );
    assert!(S::OutcomeUnknown.is_settled() && !S::OutcomeUnknown.is_terminal());
    assert!(!S::OutcomeUnknown.can_become(S::Queued));
}

#[test]
fn exit_codes_never_turn_a_failure_into_zero() {
    let outcome = |kind, code| PassengerOutcome {
        outcome: kind,
        command_exit_code: code,
        error_code: None,
        message: None,
        oom: OomEvidence::None,
    };
    assert_eq!(outcome(OutcomeKind::Succeeded, Some(0)).exit_code(), 0);
    assert_eq!(
        outcome(OutcomeKind::CommandFailed, Some(101)).exit_code(),
        101
    );
    for code in [None, Some(0), Some(-1), Some(512)] {
        assert_eq!(outcome(OutcomeKind::CommandFailed, code).exit_code(), 1);
    }
    for (kind, want) in [
        (OutcomeKind::Cancelled, 203),
        (OutcomeKind::TimedOut, 204),
        (OutcomeKind::InfrastructureFailed, 205),
        (OutcomeKind::Unschedulable, 206),
        (OutcomeKind::Unknown, 207),
    ] {
        assert_eq!(outcome(kind, Some(0)).exit_code(), want);
    }
}

#[test]
fn service_names_fit_swarm() {
    let passenger = TicketId::new();
    let name = service_name(&"p".repeat(MAX_FLEET_NAME), passenger, MAX_TRIPS);
    assert!(name.len() <= 63, "{} {name}", name.len());
    assert_eq!(
        service_name("local", passenger, 1),
        format!("depot-local-{}-a1", passenger.0.simple())
    );
    assert_eq!(
        passenger.to_string().parse::<TicketId>().unwrap(),
        passenger
    );
    assert_eq!(code("x".parse::<TicketId>()), ErrorCode::InvalidArgument);
    assert!(TicketId::new() > passenger, "ids sort by creation");
}

#[test]
fn a_fleet_name_over_the_limit_is_refused_and_the_longest_one_fits() {
    assert_eq!(MAX_FLEET_NAME, 19);
    let longest = format!("[fleet]\nname = \"{}\"\n", "p".repeat(MAX_FLEET_NAME));
    let mut config = DepotConfig::parse(&longest).unwrap();
    config.validate().unwrap();
    config.fleet.name.push('p');
    let refused = config.validate().unwrap_err();
    assert_eq!(refused.code, ErrorCode::InvalidConfig);
    assert!(
        refused.message.contains("fleet.name"),
        "{}",
        refused.message
    );
}

fn service(passenger: TicketId, cpu: &str, memory: &str) -> Launch {
    Launch {
        fleet: "local".into(),
        ticket_id: passenger,
        trip_id: TripId::new(),
        trip_number: 1,
        image: "r@sha256:0".into(),
        command: vec!["true".into()],
        env: BTreeMap::new(),
        resources: ResourceRequest::parse(cpu, memory).unwrap(),
        pids_limit: 64,
        platform: Default::default(),
        bus: None,
        secrets: Vec::new(),
        gpus: 0,
        caches: Vec::new(),
        binds: Vec::new(),
        reserve_memory_bytes: None,
        manifest: None,
        blobs: None,
        deadline_ms: None,
        sidecars: false,
        nested_engine: false,
        quiet_host: false,
    }
}

#[tokio::test]
async fn the_fake_fleet_queues_by_seat_reservation_and_places_when_room_frees() {
    let fleet = FakeDriver::new(Arc::new(FakeClock::at(5)));
    fleet.add_bus("a", ResourceRequest::parse("2", "4GiB").unwrap());
    fleet.add_bus("b", ResourceRequest::parse("4", "8GiB").unwrap());
    let specs = [("2", "4GiB"), ("4", "8GiB"), ("1", "1GiB"), ("8", "1GiB")]
        .map(|(c, m)| service(TicketId::new(), c, m));
    for s in &specs {
        fleet.launch(s).await.unwrap();
    }
    let task = |i: usize| {
        let name = specs[i].name();
        let fleet = &fleet;
        async move { fleet.inspect(&name).await.unwrap().unwrap() }
    };
    assert_eq!(task(0).await.bus_id.as_deref(), Some("a"));
    assert_eq!(task(1).await.bus_id.as_deref(), Some("b"));
    assert_eq!(
        task(2).await.task,
        TaskState::Pending(PendingReason::InsufficientResources)
    );
    assert_eq!(
        task(3).await.task,
        TaskState::Pending(PendingReason::NoSuitableBus)
    );
    let buses = fleet.buses().await.unwrap();
    assert_eq!(buses[0].reserved, Some(specs[0].resources));
    assert!(!buses
        .iter()
        .any(|w| w.could_fit(&specs[3].resources, Default::default(), &[], 0)));
    fleet.finish(&specs[0].name(), 0);
    assert_eq!(task(2).await.task, TaskState::Running);
    assert_eq!(
        task(0).await.task.passenger_state(),
        PassengerState::Collecting
    );
    assert_eq!(
        fleet.launch(&specs[0]).await.unwrap_err().kind,
        DriverErrorKind::AlreadyExists
    );
    let labels = task(0).await.labels;
    assert_eq!(labels["depot.managed"], "true");
    assert_eq!(labels["depot.fleet"], "local");
}

#[tokio::test]
async fn the_fake_fleet_can_lose_a_response_and_its_manager() {
    let fleet = FakeDriver::new(Arc::new(FakeClock::default()));
    let s = service(TicketId::new(), "1", "1GiB");
    fleet.fail_next_create(DriverErrorKind::Ambiguous);
    assert_eq!(
        fleet.launch(&s).await.unwrap_err().kind,
        DriverErrorKind::Ambiguous
    );
    assert!(
        fleet.inspect(&s.name()).await.unwrap().is_some(),
        "created, response lost"
    );
    assert_eq!(fleet.creates(), 1);
    fleet.set_unavailable(true);
    assert_eq!(
        fleet.health().await.unwrap_err().kind,
        DriverErrorKind::Unavailable
    );
    assert_eq!(
        fleet.stop(&s.name()).await.unwrap_err().kind,
        DriverErrorKind::Unavailable
    );
    fleet.set_unavailable(false);
    fleet.push_log(&s.name(), "one");
    fleet.push_log(&s.name(), "two");
    assert_eq!(fleet.output(&s.name(), 0, 4).await.unwrap().chunks.len(), 1);
    fleet.stop(&s.name()).await.unwrap();
    fleet.stop(&s.name()).await.unwrap();
    assert!(fleet.list_owned().await.unwrap().is_empty());
}

#[tokio::test]
async fn the_fake_client_deduplicates_by_key_and_refuses_a_changed_request() {
    let client = FakeClient::default();
    let r = request();
    let first = client.submit(&r).await.unwrap();
    let again = client.submit(&r).await.unwrap();
    assert_eq!(
        (again.ticket_id, again.deduplicated),
        (first.ticket_id, true)
    );
    let mut changed = r.clone();
    changed.argv.push("--release".into());
    assert_eq!(
        code(client.submit(&changed).await),
        ErrorCode::IdempotencyConflict
    );
    let mut unstaged = request();
    unstaged.luggage = Some("b".repeat(64));
    assert_eq!(
        code(client.submit(&unstaged).await),
        ErrorCode::LuggageInvalid
    );
}

#[tokio::test]
async fn the_fake_client_follows_the_rules_for_logs_cancel_retry_and_lists() {
    let client = FakeClient::default();
    let passenger = client.submit(&request()).await.unwrap().ticket_id;
    for s in [PassengerState::Submitted, PassengerState::Running] {
        client.set_state(passenger, s, None).unwrap();
    }
    assert_eq!(
        code(client.set_state(passenger, PassengerState::Succeeded, None)),
        ErrorCode::InvalidState
    );
    client
        .push_log(passenger, LogStream::Stdout, "aaaa")
        .unwrap();
    client
        .push_log(passenger, LogStream::Stderr, "bbbb")
        .unwrap();
    let page = client.logs(passenger, 0, 1).await.unwrap();
    assert_eq!(
        (page.chunks.len(), page.next_cursor, page.eof),
        (1, 1, false)
    );
    let page = client.logs(passenger, page.next_cursor, 100).await.unwrap();
    assert_eq!(
        (page.chunks[0].data.as_str(), page.next_cursor),
        ("bbbb", 2)
    );
    // A wait that gives up leaves the passenger alone.
    assert!(!client.wait(passenger, 1).await.unwrap().terminal);
    assert_eq!(
        code(client.retry(passenger, false).await),
        ErrorCode::InvalidState
    );
    assert_eq!(
        client.cancel(passenger).await.unwrap().state,
        PassengerState::CancelRequested
    );
    assert_eq!(
        client.cancel(passenger).await.unwrap().state,
        PassengerState::CancelRequested
    );
    client
        .set_state(passenger, PassengerState::OutcomeUnknown, Some("bus lost"))
        .unwrap();
    assert!(client.wait(passenger, 1).await.unwrap().terminal);
    assert_eq!(
        code(client.retry(passenger, false).await),
        ErrorCode::RetryNeedsAcknowledge
    );
    let retry = client.retry(passenger, true).await.unwrap();
    assert_eq!(
        (retry.trip_number, retry.previous_outcome_unknown),
        (2, true)
    );
    assert_eq!(
        client.status(passenger).await.unwrap().state,
        PassengerState::Queued
    );

    let other = client.submit(&request()).await.unwrap().ticket_id;
    let page = client
        .list(&ListQuery {
            limit: Some(1),
            ..ListQuery::default()
        })
        .await
        .unwrap();
    assert_eq!(page.passengers[0].id, other, "newest first");
    let page = client
        .list(&ListQuery {
            cursor: page.next_cursor,
            ..ListQuery::default()
        })
        .await
        .unwrap();
    assert_eq!(
        (
            page.passengers.len(),
            page.passengers[0].id,
            page.next_cursor
        ),
        (1, passenger, None)
    );

    client.add_parcel(passenger, "target/app", b"abc").unwrap();
    let parcel = client.parcels(passenger).await.unwrap().parcels.remove(0);
    assert!(parcel.sha256.starts_with("ba7816bf"));
    let mut out = Vec::new();
    client
        .fetch_parcel(passenger, &parcel.id, &mut out)
        .await
        .unwrap();
    assert_eq!(out, b"abc");

    client.set_unavailable(true);
    let e = client.status(passenger).await.unwrap_err();
    assert_eq!(e.code, ErrorCode::CoordinatorUnavailable);
    assert!(e.retryable);
}

#[test]
fn memory_is_always_whole_gib_582() {
    use busfactory_depot_core::resources::format_memory;
    assert_eq!(format_memory(0), "0GiB");
    assert_eq!(format_memory(28_504_420 << 10), "27GiB");
    assert_eq!(format_memory(93_402_920 << 10), "89GiB");
    assert_eq!(format_memory(1536 << 20), "2GiB");
    assert_eq!(format_memory(6 << 20), "0GiB");
}
