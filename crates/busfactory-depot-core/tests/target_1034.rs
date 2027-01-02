use std::collections::BTreeMap;

use busfactory_depot_core::api::QueueBlock;
use busfactory_depot_core::config::{asked_labels, DepotConfig, Image};
use busfactory_depot_core::target::target_of;
use busfactory_depot_core::{
    Arch, Availability, BusInfo, PassengerRequest, PassengerState, PassengerStatus, Platform,
    ResourceRequest, TicketId, TripStatus,
};
use serde_json::{json, Value};

const GIB: u64 = 1 << 30;

fn bus(id: &str, arch: Arch, labels: &[&str], cpus: u64, gib: u64) -> BusInfo {
    BusInfo {
        id: id.into(),
        hostname: id.into(),
        platform: Platform { arch },
        eligible: true,
        ineligible_reasons: Vec::new(),
        availability: Availability::Ready,
        total: ResourceRequest {
            nano_cpus: cpus * 1_000_000_000,
            memory_bytes: gib * GIB,
        },
        reserved: None,
        observed_at_ms: 1,
        labels: labels.iter().map(|l| (*l).to_owned()).collect(),
        exclusive: Vec::new(),
        hardware: None,
        engine: None,
        declared: None,
        gpus: Default::default(),
        host: None,
        availability_reason: None,
        disk: None,
        load: None,
        held_back: None,
        guard: None,
        hosts_coordinator: false,
        driver: None,
        disk_note: None,
        disk_cache_bytes: None,
        queues: Vec::new(),
        lent_to: Vec::new(),
    }
}

fn fleet() -> Vec<BusInfo> {
    vec![
        bus("colima", Arch::Arm64, &["bench"], 4, 10),
        bus("mars", Arch::Amd64, &[], 16, 64),
        bus("docker-desktop", Arch::Arm64, &[], 8, 16),
    ]
}

fn request(extra: Value) -> PassengerRequest {
    let mut body = json!({
        "argv": ["cargo", "test"],
        "image": "rust",
        "resources": {"nano_cpus": 1_000_000_000u64, "memory_bytes": GIB},
        "execution_timeout_seconds": 600,
        "idempotency_key": "k",
    });
    body.as_object_mut()
        .unwrap()
        .extend(extra.as_object().unwrap().clone());
    serde_json::from_value(body).unwrap()
}

fn target(request: &PassengerRequest, buses: &[BusInfo]) -> String {
    target_of(request, &BTreeMap::new(), "default", buses)
}

#[test]
fn a_bench_label_and_an_arm64_image_can_only_ride_colima_1034() {
    let wants = request(json!({"requires": ["bench"], "platform": {"arch": "arm64"}}));
    assert_eq!(target(&wants, &fleet()), "label bench, arm64 (1 bus)");
}

#[test]
fn a_passenger_any_bus_will_do_for_says_any_1034() {
    let anywhere = request(json!({"platform": {"arch": "amd64"}}));
    let all_amd64: Vec<BusInfo> = ["a", "b"]
        .iter()
        .map(|id| bus(id, Arch::Amd64, &[], 4, 8))
        .collect();
    assert_eq!(target(&anywhere, &all_amd64), "any");
}

#[test]
fn an_architecture_alone_names_the_architecture_and_how_many_buses_have_it_1034() {
    let arm = request(json!({"platform": {"arch": "arm64"}}));
    assert_eq!(target(&arm, &fleet()), "arm64 (2 buses)");
    let amd = request(json!({"platform": {"arch": "amd64"}}));
    assert_eq!(target(&amd, &fleet()), "amd64 (1 bus)");
}

#[test]
fn a_pin_to_a_bus_names_the_bus_1034() {
    let pinned = request(json!({"requires": ["bus:mars"], "platform": {"arch": "amd64"}}));
    assert_eq!(target(&pinned, &fleet()), "bus mars, amd64 (1 bus)");
}

#[test]
fn a_label_nobody_carries_says_no_bus_could_take_it_1034() {
    let wants = request(json!({"requires": ["gpu-lab"], "platform": {"arch": "amd64"}}));
    assert_eq!(target(&wants, &fleet()), "label gpu-lab, amd64 (0 buses)");
}

#[test]
fn a_request_for_both_architectures_is_not_narrowed_by_architecture_1034() {
    let either = request(json!({
        "platform": {"arch": "amd64"},
        "alternatives": [
            {"image": "rust", "platform": {"arch": "amd64"}},
            {"image": "rust-arm64", "platform": {"arch": "arm64"}}
        ]
    }));
    assert_eq!(target(&either, &fleet()), "any");
}

#[test]
fn a_size_only_one_bus_can_hold_is_a_narrowing_too_1034() {
    let big = request(json!({
        "platform": {"arch": "amd64"},
        "resources": {"nano_cpus": 12_000_000_000u64, "memory_bytes": 32 * GIB},
    }));
    let all_amd64 = vec![
        bus("big", Arch::Amd64, &[], 16, 64),
        bus("small", Arch::Amd64, &[], 4, 8),
    ];
    assert_eq!(target(&big, &all_amd64), "size (1 bus)");
}

#[test]
fn a_bus_outside_the_fleet_is_not_counted_1034() {
    let mut buses = fleet();
    buses[0].eligible = false;
    let wants = request(json!({"requires": ["bench"], "platform": {"arch": "arm64"}}));
    assert_eq!(target(&wants, &buses), "label bench, arm64 (0 buses)");
}

#[test]
fn the_count_is_the_number_of_buses_the_eligibility_check_dispatch_uses_accepts_1034() {
    let queues = BTreeMap::new();
    let cases = [
        json!({"requires": ["bench"], "platform": {"arch": "arm64"}}),
        json!({"platform": {"arch": "arm64"}}),
        json!({"platform": {"arch": "amd64"}}),
        json!({"requires": ["bus:mars"], "platform": {"arch": "amd64"}}),
        json!({"requires": ["nothing"], "platform": {"arch": "amd64"}}),
        json!({"platform": {"arch": "arm64"}, "resources": {"nano_cpus": 6_000_000_000u64, "memory_bytes": 12 * GIB}}),
    ];
    for case in cases {
        let wants = request(case.clone());
        let asked = asked_labels(&queues, "default", &wants.requires);
        let fits = fleet()
            .iter()
            .filter(|w| w.serves(&queues, "default"))
            .filter(|w| {
                w.could_fit(
                    &wants.seat_reservation(),
                    wants.platform,
                    &asked,
                    wants.gpus,
                )
            })
            .count();
        let said = target(&wants, &fleet());
        assert!(
            said.ends_with(&format!(
                "({fits} {})",
                if fits == 1 { "bus" } else { "buses" }
            )),
            "{case}: {said} but dispatch accepts {fits}"
        );
    }
}

#[test]
fn a_queue_that_requires_a_label_narrows_every_passenger_in_it_1034() {
    let mut config = DepotConfig::default();
    config.queues.insert(
        "pw".into(),
        serde_json::from_value(json!({
            "requires": ["bench"],
            "buses": ["colima", "mars", "docker-desktop"]
        }))
        .unwrap(),
    );
    let wants = request(json!({"platform": {"arch": "arm64"}}));
    let said = target_of(&wants, &config.queues(), "pw", &fleet());
    assert_eq!(said, "label bench, arm64 (1 bus)");
}

#[test]
fn a_plain_passenger_with_no_eligible_bus_in_its_queue_says_any_with_zero_buses_1034() {
    let plain = request(json!({"platform": {"arch": "amd64"}}));
    assert_eq!(target(&plain, &[]), "any (0 buses)");
    let mut out = fleet();
    out.iter_mut().for_each(|w| w.eligible = false);
    assert_eq!(target(&plain, &out), "any (0 buses)");
}

#[test]
fn a_borrowing_queue_counts_the_buses_lent_to_it_1034() {
    let mut config = DepotConfig::default();
    config.queues.insert(
        "main".into(),
        serde_json::from_value(json!({
            "buses": ["mars", "colima"],
            "lend_to": ["batch"]
        }))
        .unwrap(),
    );
    config
        .queues
        .insert("batch".into(), serde_json::from_value(json!({})).unwrap());
    let wants = request(json!({"platform": {"arch": "amd64"}}));
    let said = target_of(&wants, &config.queues(), "batch", &fleet());
    assert_eq!(said, "amd64 (1 bus)");
}

fn queued(wants: PassengerRequest) -> PassengerStatus {
    let trip: TripStatus = serde_json::from_value(json!({
        "id": TicketId::new(),
        "number": 1,
        "state": "queued",
        "bus_id": null,
        "created_at_ms": 1,
        "started_at_ms": null,
        "finished_at_ms": null,
        "outcome": null,
    }))
    .unwrap();
    PassengerStatus {
        id: TicketId::new(),
        state: PassengerState::Queued,
        reason: None,
        trip,
        request: wants,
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
        target: None,
        group: None,
    }
}

#[test]
fn the_head_of_a_queue_block_carries_the_same_target_text_1034() {
    let mut config = DepotConfig::default();
    config.images.insert(
        "rust".into(),
        Image {
            reference: format!("registry.local/depot-rust@sha256:{}", "a".repeat(64)),
            platform: Default::default(),
            toolchains: Vec::new(),
        },
    );
    let head = queued(request(
        json!({"requires": ["bench"], "platform": {"arch": "arm64"}}),
    ));
    let blocks = QueueBlock::all(&config, &fleet(), &[head], &[], None, 10);
    let shown = blocks[0].head.as_ref().unwrap().target.as_deref();
    assert_eq!(shown, Some("label bench, arm64 (1 bus)"));
}

#[test]
fn a_reply_from_an_older_coordinator_without_a_target_still_reads_1034() {
    let mut status = serde_json::to_value(queued(request(json!({})))).unwrap();
    assert!(status.get("target").is_none());
    status["target"] = json!("arm64 (2 buses)");
    let read: PassengerStatus = serde_json::from_value(status).unwrap();
    assert_eq!(read.target.as_deref(), Some("arm64 (2 buses)"));
}
