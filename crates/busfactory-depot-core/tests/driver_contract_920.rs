use std::collections::BTreeMap;
use std::sync::Arc;

use busfactory_depot_core::clock::FakeClock;
use busfactory_depot_core::driver::{Driver, DriverErrorKind, ErrorClass, Launch, CONTRACT};
use busfactory_depot_core::fake::FakeDriver;
use busfactory_depot_core::resources::ResourceRequest;
use busfactory_depot_core::{TicketId, TripId};

fn launch() -> Launch {
    Launch {
        fleet: "local".into(),
        ticket_id: TicketId::new(),
        trip_id: TripId::new(),
        trip_number: 1,
        image: "r@sha256:0".into(),
        command: vec!["true".into()],
        env: BTreeMap::new(),
        resources: ResourceRequest::parse("1", "1GiB").unwrap(),
        reserve_memory_bytes: None,
        pids_limit: 64,
        platform: Default::default(),
        bus: None,
        secrets: Vec::new(),
        gpus: 0,
        caches: Vec::new(),
        binds: Vec::new(),
        manifest: None,
        blobs: None,
        deadline_ms: None,
        sidecars: false,
        nested_engine: false,
        quiet_host: false,
    }
}

fn fake() -> FakeDriver {
    let fake = FakeDriver::new(Arc::new(FakeClock::default()));
    fake.add_bus("a", ResourceRequest::parse("4", "8GiB").unwrap());
    fake
}

#[test]
fn the_fake_reports_the_contract_it_was_built_against_920() {
    assert_eq!(fake().capabilities().contract, CONTRACT);
}

#[test]
fn every_error_kind_has_exactly_one_class_and_ambiguous_is_the_only_unknown_one_920() {
    let expected = |kind: DriverErrorKind| match kind {
        DriverErrorKind::Unavailable => ErrorClass::Retryable,
        DriverErrorKind::Rejected | DriverErrorKind::NotOwned => ErrorClass::Fatal,
        DriverErrorKind::AlreadyExists => ErrorClass::Adopt,
        DriverErrorKind::Ambiguous => ErrorClass::UnknownOutcome,
    };
    let kinds = [
        DriverErrorKind::Unavailable,
        DriverErrorKind::AlreadyExists,
        DriverErrorKind::NotOwned,
        DriverErrorKind::Rejected,
        DriverErrorKind::Ambiguous,
    ];
    for kind in kinds {
        assert_eq!(kind.class(), expected(kind), "{kind:?}");
    }
    let unknown: Vec<_> = kinds
        .into_iter()
        .filter(|kind| kind.class() == ErrorClass::UnknownOutcome)
        .collect();
    assert_eq!(unknown, [DriverErrorKind::Ambiguous]);
}

#[tokio::test]
async fn output_resumes_after_a_sequence_number_with_no_repeat_920() {
    let fake = fake();
    let job = launch();
    fake.launch(&job).await.unwrap();
    for line in ["one", "two", "three"] {
        fake.push_log(&job.name(), line);
    }
    let all = fake.output(&job.name(), 0, 1024).await.unwrap();
    assert_eq!(
        all.chunks.iter().map(|c| c.seq).collect::<Vec<_>>(),
        [1, 2, 3]
    );
    assert!(!all.truncated);
    let rest = fake.output(&job.name(), 1, 1024).await.unwrap();
    assert_eq!(
        rest.chunks
            .iter()
            .map(|c| c.data.as_str())
            .collect::<Vec<_>>(),
        ["two", "three"]
    );
    let none = fake.output(&job.name(), 3, 1024).await.unwrap();
    assert!(none.chunks.is_empty());
    assert!(!none.truncated);
}

#[tokio::test]
async fn output_says_when_the_cap_cut_it_920() {
    let fake = fake();
    let job = launch();
    fake.launch(&job).await.unwrap();
    for line in ["one", "two", "three"] {
        fake.push_log(&job.name(), line);
    }
    let page = fake.output(&job.name(), 0, 6).await.unwrap();
    assert_eq!(page.chunks.len(), 2);
    assert!(page.truncated);
    let resumed = fake.output(&job.name(), 2, 1024).await.unwrap();
    assert_eq!(resumed.chunks.len(), 1);
    assert!(!resumed.truncated);
}

#[test]
fn the_driver_source_holds_no_word_of_any_one_executor_920() {
    let source = include_str!("../src/driver.rs").to_ascii_lowercase();
    for word in ["node.labels", "node.id", "replicated", "swarm"] {
        assert!(!source.contains(word), "driver.rs mentions {word}");
    }
}

#[tokio::test]
async fn a_health_check_outside_the_pass_leaves_the_slowest_call_alone_920() {
    let fake = fake();
    fake.delay("fleet_observation", std::time::Duration::from_millis(5));
    fake.fleet().await.unwrap();
    fake.health().await.unwrap();
    let kept = fake.readings().slowest_call.map(|(call, _)| call);
    assert_eq!(kept.as_deref(), Some("fleet_observation"));
    let taken = fake.take_slowest_call().map(|(call, _)| call);
    assert_eq!(taken.as_deref(), Some("fleet_observation"));
    assert_eq!(fake.take_slowest_call(), None);
}
