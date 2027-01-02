use busfactory_depot::commands::{describe_lines, list_lines, queue_lines};
use busfactory_depot_core::api::{ListPage, QueueBlock, QueueHead, QueueLimits, QueueResponse};
use busfactory_depot_core::config::{DepotConfig, PassengerSpec};
use busfactory_depot_core::{PassengerState, PassengerStatus, TicketId, TripStatus};
use serde_json::json;

const LIVE: &str = "label bench, arm64 (1 bus)";

fn passenger(state: PassengerState, bus: Option<&str>, target: Option<&str>) -> PassengerStatus {
    let request = DepotConfig::default()
        .request(PassengerSpec {
            argv: vec!["cargo".into(), "test".into()],
            cpu: Some("1".into()),
            memory: Some("1GiB".into()),
            idempotency_key: Some(format!("k{}", TicketId::new())),
            ..PassengerSpec::default()
        })
        .unwrap();
    let trip: TripStatus = serde_json::from_value(json!({
        "id": TicketId::new(),
        "number": 1,
        "state": state,
        "bus_id": bus,
        "created_at_ms": 1,
        "started_at_ms": null,
        "finished_at_ms": null,
        "outcome": null,
    }))
    .unwrap();
    PassengerStatus {
        id: TicketId::new(),
        state,
        reason: None,
        trip,
        request,
        principal: "local".into(),
        created_at_ms: 1,
        updated_at_ms: 1,
        hint: None,
        placement: None,
        estimate: None,
        estimate_seconds: None,
        estimate_source: None,
        submitter: None,
        git_repo: None,
        queue: None,
        target: target.map(str::to_owned),
        group: None,
    }
}

#[test]
fn depot_passengers_prints_the_target_of_a_waiting_passenger_in_the_bus_position_1034() {
    let page = ListPage {
        passengers: vec![
            passenger(PassengerState::Queued, None, Some(LIVE)),
            passenger(PassengerState::Running, Some("mars"), Some("any")),
            passenger(PassengerState::Queued, None, None),
        ],
        next_cursor: None,
        observed_at_ms: 0,
        buses: Vec::new(),
    };
    let rows = list_lines(&page);
    assert!(rows[0].contains("BUS"), "{rows:?}");
    assert!(!rows[0].contains("TARGET"), "{rows:?}");
    assert!(rows[1].contains(LIVE), "{rows:?}");
    assert!(
        rows[2].contains("mars") && !rows[2].contains("any"),
        "{rows:?}"
    );
    assert!(!rows[3].contains("any"), "{rows:?}");
}

#[test]
fn depot_status_prints_the_target_on_the_bus_line_of_a_waiting_passenger_1034() {
    let waiting = passenger(PassengerState::Queued, None, Some(LIVE));
    let lines = describe_lines(&waiting);
    assert!(
        lines
            .iter()
            .any(|l| l.starts_with("bus") && l.contains(LIVE)),
        "{lines:?}"
    );
    let running = passenger(PassengerState::Running, Some("mars"), Some("any"));
    let lines = describe_lines(&running);
    assert!(
        lines
            .iter()
            .any(|l| l.starts_with("bus") && l.contains("mars")),
        "{lines:?}"
    );
    assert!(!lines.iter().any(|l| l.contains("any")), "{lines:?}");
}

#[test]
fn depot_queue_prints_the_target_of_each_queue_block_head_1034() {
    let block = QueueBlock {
        name: "pw".into(),
        priority: 50,
        derived: false,
        queued: Some(1),
        running: Some(0),
        oldest_wait_ms: Some(5_000),
        startable_within_timeout: 0,
        limits: QueueLimits::default(),
        lend_to: Vec::new(),
        profiles: Vec::new(),
        buses: Vec::new(),
        head: Some(QueueHead {
            ticket_id: TicketId::new(),
            profile: "pw".into(),
            waited_ms: 5_000,
            reason: Some("waits for a bus".into()),
            target: Some(LIVE.into()),
        }),
    };
    let other = QueueBlock {
        name: "default".into(),
        head: None,
        ..block.clone()
    };
    let reply = QueueResponse {
        queues: vec![block, other],
        ..QueueResponse::default()
    };
    let lines = queue_lines(&reply);
    assert!(
        lines.iter().any(|l| l.contains("pw") && l.ends_with(LIVE)),
        "{lines:?}"
    );
}

#[test]
fn a_queue_block_head_from_an_older_coordinator_prints_without_a_target_1034() {
    let block = QueueBlock {
        name: "pw".into(),
        priority: 50,
        derived: false,
        queued: Some(1),
        running: Some(0),
        oldest_wait_ms: Some(5_000),
        startable_within_timeout: 0,
        limits: QueueLimits::default(),
        lend_to: Vec::new(),
        profiles: Vec::new(),
        buses: Vec::new(),
        head: Some(QueueHead {
            ticket_id: TicketId::new(),
            profile: "pw".into(),
            waited_ms: 5_000,
            reason: None,
            target: None,
        }),
    };
    let other = QueueBlock {
        name: "default".into(),
        head: None,
        ..block.clone()
    };
    let reply = QueueResponse {
        queues: vec![block, other],
        ..QueueResponse::default()
    };
    let lines = queue_lines(&reply);
    assert!(!lines.iter().any(|l| l.contains("arm64")), "{lines:?}");
}

#[test]
fn a_passenger_that_is_not_waiting_prints_no_target_without_a_bus_1034() {
    for state in [
        PassengerState::Starting,
        PassengerState::Running,
        PassengerState::CancelRequested,
    ] {
        let p = passenger(state, None, Some("any (0 buses)"));
        let page = ListPage {
            passengers: vec![p.clone()],
            next_cursor: None,
            observed_at_ms: 0,
            buses: Vec::new(),
        };
        let rows = list_lines(&page);
        assert!(!rows[1].contains("any (0 buses)"), "{state:?} {rows:?}");
        let lines = describe_lines(&p);
        assert!(
            !lines.iter().any(|l| l.contains("any (0 buses)")),
            "{state:?} {lines:?}"
        );
    }
    for state in [
        PassengerState::Staging,
        PassengerState::Queued,
        PassengerState::Submitted,
        PassengerState::PendingCapacity,
    ] {
        let p = passenger(state, None, Some("any"));
        let lines = describe_lines(&p);
        assert!(
            lines
                .iter()
                .any(|l| l.starts_with("bus") && l.contains("any")),
            "{state:?} {lines:?}"
        );
    }
}
