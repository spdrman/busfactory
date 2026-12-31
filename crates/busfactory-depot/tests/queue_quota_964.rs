use std::sync::Arc;

use busfactory_depot::auth::Principal;
use busfactory_depot::coordinator::Coordinator;
use busfactory_depot_core::clock::FakeClock;
use busfactory_depot_core::config::{DepotConfig, Image};
use busfactory_depot_core::fake::FakeDriver;
use busfactory_depot_core::{ErrorCode, PassengerRequest, ResourceRequest};
use serde_json::{json, Value};

const GIB: u64 = 1 << 30;

fn principal(name: &str, operator: bool) -> Principal {
    Principal {
        name: name.into(),
        operator,
    }
}

fn rig(fleet_extra: &str, queues: &str) -> Arc<Coordinator> {
    let dir = Box::leak(Box::new(tempfile::tempdir().unwrap()));
    let clock = Arc::new(FakeClock::at(1_000_000));
    let backend = Arc::new(FakeDriver::new(clock.clone()));
    for bus in ["a", "b"] {
        backend.add_bus(
            bus,
            ResourceRequest {
                nano_cpus: 8_000_000_000,
                memory_bytes: 16 * GIB,
            },
        );
    }
    let mut config = DepotConfig::parse(&format!(
        "[fleet]\nname = \"home\"\n{fleet_extra}\n[buses.a]\n[buses.b]\n[buses.mars]\n{queues}"
    ))
    .unwrap();
    config.server.state_dir = dir.path().join("state");
    config.images.insert(
        "rust".into(),
        Image {
            reference: format!("registry.local/depot-rust@sha256:{}", "a".repeat(64)),
            platform: Default::default(),
            toolchains: Vec::new(),
        },
    );
    Coordinator::open(config, None, backend, clock).unwrap()
}

fn body(key: &str, extra: Value) -> PassengerRequest {
    let mut wanted = json!({
        "argv": ["cargo", "test"],
        "image": "rust",
        "resources": {"nano_cpus": 1_000_000_000u64, "memory_bytes": GIB},
        "execution_timeout_seconds": 600,
        "idempotency_key": key,
    });
    for (k, v) in extra.as_object().unwrap() {
        wanted[k] = v.clone();
    }
    serde_json::from_value(wanted).unwrap()
}

const TWO: &str =
    "[queues.alpha]\nbuses = [\"a\"]\nmax_unfinished = 2\n[queues.beta]\nbuses = [\"b\"]\n";

#[test]
fn a_queue_at_max_unfinished_answers_429_naming_its_key_with_retry_after_967() {
    let c = rig("", TWO);
    let alice = principal("alice", false);
    for i in 0..2 {
        c.submit(&alice, &body(&format!("k{i}"), json!({"queue": "alpha"})))
            .unwrap();
    }
    let full = c
        .submit(&alice, &body("k2", json!({"queue": "alpha"})))
        .unwrap_err();
    assert_eq!(full.code, ErrorCode::QuotaExceeded);
    assert!(full.retryable);
    assert!(
        full.message.contains("queues.alpha.max_unfinished"),
        "{}",
        full.message
    );
    assert!(full.message.contains("retry in about"), "{}", full.message);
    c.submit(&alice, &body("k3", json!({"queue": "beta"})))
        .unwrap();
}

#[test]
fn a_queue_cap_of_zero_means_the_fleet_limit_967() {
    let c = rig(
        "",
        "[queues.alpha]\nbuses = [\"a\"]\n[queues.beta]\nbuses = [\"b\"]\n",
    );
    let alice = principal("alice", false);
    for i in 0..6 {
        c.submit(&alice, &body(&format!("k{i}"), json!({"queue": "alpha"})))
            .unwrap();
    }
}

#[test]
fn the_per_project_cap_of_a_queue_counts_only_that_queue_967() {
    let c = rig(
        "",
        "[queues.alpha]\nbuses = [\"a\"]\nmax_unfinished_per_project = 2\n[queues.beta]\nbuses = [\"b\"]\n",
    );
    let alice = principal("alice", false);
    for i in 0..2 {
        c.submit(
            &alice,
            &body(&format!("a{i}"), json!({"queue": "alpha", "project": "p"})),
        )
        .unwrap();
    }
    for i in 0..4 {
        c.submit(
            &alice,
            &body(&format!("b{i}"), json!({"queue": "beta", "project": "p"})),
        )
        .unwrap();
    }
    c.submit(
        &alice,
        &body("other", json!({"queue": "alpha", "project": "q"})),
    )
    .unwrap();
    let over = c
        .submit(
            &alice,
            &body("a2", json!({"queue": "alpha", "project": "p"})),
        )
        .unwrap_err();
    assert_eq!(over.code, ErrorCode::QuotaExceeded);
    assert!(over.retryable);
    assert!(
        over.message
            .contains("queues.alpha.max_unfinished_per_project"),
        "{}",
        over.message
    );
    assert!(over.message.contains("retry in about"), "{}", over.message);
}

#[test]
fn the_fleet_per_project_cap_still_counts_across_queues_967() {
    let c = rig(
        "max_passengers_per_project = 3",
        "[queues.alpha]\nbuses = [\"a\"]\nmax_unfinished_per_project = 9\n[queues.beta]\nbuses = [\"b\"]\nmax_unfinished_per_project = 9\n",
    );
    let alice = principal("alice", false);
    for (i, queue) in ["alpha", "beta", "alpha"].into_iter().enumerate() {
        c.submit(
            &alice,
            &body(&format!("k{i}"), json!({"queue": queue, "project": "p"})),
        )
        .unwrap();
    }
    for (i, queue) in ["alpha", "beta"].into_iter().enumerate() {
        let over = c
            .submit(
                &alice,
                &body(&format!("x{i}"), json!({"queue": queue, "project": "p"})),
            )
            .unwrap_err();
        assert_eq!(over.code, ErrorCode::QuotaExceeded);
        assert!(
            over.message.contains("fleet.max_passengers_per_project"),
            "{}",
            over.message
        );
    }
}

#[test]
fn the_fleet_total_cap_still_counts_across_queues_967() {
    let c = rig("max_accepted_passengers = 2", TWO);
    let alice = principal("alice", false);
    c.submit(&alice, &body("k0", json!({"queue": "alpha"})))
        .unwrap();
    c.submit(&alice, &body("k1", json!({"queue": "beta"})))
        .unwrap();
    let full = c
        .submit(&alice, &body("k2", json!({"queue": "beta"})))
        .unwrap_err();
    assert_eq!(full.code, ErrorCode::QuotaExceeded);
    assert!(
        full.message.contains("fleet.max_accepted_passengers"),
        "{}",
        full.message
    );
}

#[test]
fn a_principal_outside_submitters_gets_permission_denied_naming_the_queue_operators_too_967() {
    let c = rig(
        "",
        "[queues.alpha]\nbuses = [\"a\"]\nsubmitters = [\"bob\"]\n[queues.beta]\nbuses = [\"b\"]\n",
    );
    for who in [principal("alice", false), principal("ops", true)] {
        let denied = c
            .submit(&who, &body("k", json!({"queue": "alpha"})))
            .unwrap_err();
        assert_eq!(denied.code, ErrorCode::PermissionDenied, "{}", who.name);
        assert!(
            denied.message.contains("queues.alpha.submitters"),
            "{}",
            denied.message
        );
        c.submit(&who, &body("k", json!({"queue": "beta"})))
            .unwrap();
    }
    let listed = c
        .submit(
            &principal("bob", false),
            &body("k", json!({"queue": "alpha"})),
        )
        .unwrap();
    assert!(!listed.deduplicated);
    let listed_operator = rig(
        "",
        "[queues.alpha]\nbuses = [\"a\"]\nsubmitters = [\"ops\"]\n[queues.beta]\nbuses = [\"b\"]\n",
    );
    listed_operator
        .submit(
            &principal("ops", true),
            &body("k", json!({"queue": "alpha"})),
        )
        .unwrap();
}

#[test]
fn a_passenger_above_the_queue_max_cpu_or_max_memory_is_refused_at_admission_967() {
    let c = rig(
        "",
        "[queues.alpha]\nbuses = [\"a\"]\nmax_cpu = \"2\"\nmax_memory = \"4GiB\"\n[queues.beta]\nbuses = [\"b\"]\n",
    );
    let alice = principal("alice", false);
    let big_cpu = json!({"queue": "alpha", "resources": {"nano_cpus": 3_000_000_000u64, "memory_bytes": GIB}});
    let big_memory = json!({"queue": "alpha", "resources": {"nano_cpus": 1_000_000_000u64, "memory_bytes": 5 * GIB}});
    let cpu = c.submit(&alice, &body("c", big_cpu)).unwrap_err();
    assert_eq!(cpu.code, ErrorCode::ResourceCapExceeded);
    assert!(
        cpu.message.contains("queues.alpha.max_cpu"),
        "{}",
        cpu.message
    );
    let memory = c.submit(&alice, &body("m", big_memory)).unwrap_err();
    assert_eq!(memory.code, ErrorCode::ResourceCapExceeded);
    assert!(
        memory.message.contains("queues.alpha.max_memory"),
        "{}",
        memory.message
    );
    let at_limit = json!({"queue": "alpha", "resources": {"nano_cpus": 2_000_000_000u64, "memory_bytes": 4 * GIB}});
    c.submit(&alice, &body("ok", at_limit)).unwrap();
    let elsewhere = json!({"queue": "beta", "resources": {"nano_cpus": 3_000_000_000u64, "memory_bytes": 5 * GIB}});
    c.submit(&alice, &body("beta", elsewhere)).unwrap();
}
