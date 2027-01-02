use busfactory_depot_core::api::QueueBlock;
use busfactory_depot_core::stats::State;
use serde_json::{json, Value};

fn row(bus: &str, standing: &str, lent_by: Option<&str>, free: Option<u64>, extra: Value) -> Value {
    let mut row = json!({
        "bus": bus, "hostname": bus, "arch": "arm64", "availability": "ready",
        "standing": standing,
        "total": {"nano_cpus": 8_000_000_000u64, "memory_bytes": 16u64 << 30},
        "running": 2,
    });
    if let Some(by) = lent_by {
        row["lent_by"] = json!(by);
    }
    if let Some(cpu) = free {
        row["free"] = json!({"nano_cpus": cpu * 1_000_000_000, "memory_bytes": 12u64 << 30});
    }
    for (key, value) in extra.as_object().cloned().unwrap_or_default() {
        row[key] = value;
    }
    row
}

fn block(name: &str, rows: Vec<Value>) -> QueueBlock {
    serde_json::from_value(json!({"name": name, "priority": 50, "buses": rows})).unwrap()
}

fn said(blocks: &[QueueBlock], of: usize, at: usize) -> String {
    blocks[of].bus_text(blocks, &blocks[of].buses[at])
}

#[test]
fn a_member_bus_says_its_free_room_972() {
    let blocks = [block(
        "default",
        vec![row("mars", "member", None, Some(6), json!({}))],
    )];
    assert_eq!(
        said(&blocks, 0, 0),
        "mars  arm64  member  free 6 of 8 cpu, 12GiB of 16GiB  running 2"
    );
}

#[test]
fn a_lent_bus_says_who_lent_it_and_the_lender_points_at_it_972() {
    let blocks = [
        block(
            "default",
            vec![row("colima", "lent", Some("bench"), Some(2), json!({}))],
        ),
        block(
            "bench",
            vec![row("colima", "member", None, Some(2), json!({}))],
        ),
    ];
    assert_eq!(
        said(&blocks, 0, 0),
        "colima  arm64  lent by bench  free 2 of 8 cpu, 12GiB of 16GiB  running 2"
    );
    assert_eq!(
        said(&blocks, 1, 0),
        "colima  arm64  member  free shown under default  running 2"
    );
}

#[test]
fn a_kept_bus_shows_no_room_and_an_unknown_room_is_said_972() {
    let blocks = [
        block(
            "default",
            vec![row("colima", "kept", Some("bench"), Some(2), json!({}))],
        ),
        block("other", vec![row("nas", "member", None, None, json!({}))]),
    ];
    assert_eq!(
        said(&blocks, 0, 0),
        "colima  arm64  kept for bench  running 2"
    );
    assert_eq!(
        said(&blocks, 1, 0),
        "nas  arm64  member  free unknown of 8 cpu, 16GiB  running 2"
    );
}

#[test]
fn a_bus_that_is_not_ready_or_is_held_back_says_why_972() {
    let blocks = [block(
        "default",
        vec![row(
            "nas",
            "member",
            None,
            Some(1),
            json!({"availability": "draining", "held_back": "waits for disk on nas"}),
        )],
    )];
    let text = said(&blocks, 0, 0);
    assert!(text.contains("  draining"), "{text}");
    assert!(
        text.contains("  held back: waits for disk on nas"),
        "{text}"
    );
}

#[test]
fn the_state_words_are_the_ones_the_cli_prints_972() {
    let words: Vec<&str> = [State::Ok, State::Busy, State::Overloaded, State::Held]
        .into_iter()
        .map(State::word)
        .collect();
    assert_eq!(words, ["ok", "busy", "overloaded", "held"]);
}

#[test]
fn a_queue_head_reads_with_its_ticket_profile_wait_reason_and_target_972() {
    let block: QueueBlock = serde_json::from_value(json!({
        "name": "bench", "priority": 50,
        "head": {
            "ticket_id": "019a0000-0000-7000-8000-000000000098",
            "profile": "unit-test", "waited_ms": 120_000,
            "reason": "waits for cpu on mars", "target": "mars",
        },
    }))
    .unwrap();
    assert_eq!(
        block.head_text().unwrap(),
        "head 019a0000-0000-7000-8000-000000000098  unit-test  waited 120s  waits for cpu on mars  target mars"
    );
    let bare: QueueBlock = serde_json::from_value(json!({"name": "x", "priority": 1})).unwrap();
    assert_eq!(bare.head_text(), None);
}
