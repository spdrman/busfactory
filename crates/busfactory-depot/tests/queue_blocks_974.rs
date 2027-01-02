use busfactory_depot::commands::{bus_lines, describe_lines, list_lines, queue_lines};
use busfactory_depot_core::api::{
    BusesResponse, ListPage, ProfileQueue, QueueBlock, QueueBus, QueueHead, QueueLimits,
    QueueResponse, Standing,
};
use busfactory_depot_core::{Arch, Availability, PassengerStatus, ResourceRequest};
use serde_json::{json, Value};

const GIB: u64 = 1 << 30;
const TICKET: &str = "0195f000-0000-7000-8000-000000000001";

fn cpus(n: u64) -> u64 {
    n * 1_000_000_000
}

fn row(
    host: &str,
    arch: Arch,
    standing: Standing,
    lent_by: Option<&str>,
    free: Option<(u64, u64)>,
) -> QueueBus {
    QueueBus {
        bus: host.into(),
        hostname: host.into(),
        arch: arch.as_str().into(),
        availability: Availability::Ready,
        standing,
        lent_by: lent_by.map(str::to_string),
        total: ResourceRequest {
            nano_cpus: cpus(8),
            memory_bytes: 6 * GIB,
        },
        free: free.map(|(cpu, gib)| ResourceRequest {
            nano_cpus: cpus(cpu),
            memory_bytes: gib * GIB,
        }),
        running: 0,
        held_back: None,
    }
}

fn block(name: &str, priority: u32, buses: Vec<QueueBus>) -> QueueBlock {
    QueueBlock {
        name: name.into(),
        priority,
        derived: false,
        queued: Some(2),
        running: Some(1),
        oldest_wait_ms: Some(5_000),
        limits: QueueLimits::default(),
        lend_to: Vec::new(),
        profiles: vec![ProfileQueue {
            profile: format!("{name}-profile"),
            queued: 2,
            oldest_wait_ms: 5_000,
        }],
        buses,
        startable_within_timeout: 0,
        head: Some(QueueHead {
            ticket_id: serde_json::from_value(json!(TICKET)).unwrap(),
            profile: format!("{name}-profile"),
            waited_ms: 5_000,
            reason: Some(format!("{name} waits for a bus")),
            target: None,
        }),
    }
}

fn reply(queues: Vec<QueueBlock>) -> QueueResponse {
    QueueResponse {
        queued: 2,
        outstanding: 1,
        accepted_limit: 10,
        per_project_limit: 5,
        queue_timeout_seconds: 3600,
        startable_within_timeout: 100,
        profiles: vec![ProfileQueue {
            profile: "pw".into(),
            queued: 2,
            oldest_wait_ms: 12_000,
        }],
        queues,
        ..QueueResponse::default()
    }
}

fn first_line() -> &'static str {
    "2 queued, 1 running or starting (the fleet accepts 10 unfinished passengers, 5 per project)"
}

fn at(lines: &[String], start: &str) -> usize {
    lines
        .iter()
        .position(|l| l.starts_with(start))
        .unwrap_or_else(|| panic!("no line starts with {start:?} in {lines:#?}"))
}

#[test]
fn one_queue_prints_todays_lines_plus_the_buses_rows_974() {
    let only = block(
        "default",
        0,
        vec![row(
            "mars",
            Arch::Amd64,
            Standing::Member,
            None,
            Some((2, 2)),
        )],
    );
    let lines = queue_lines(&reply(vec![only]));
    assert_eq!(lines[0], first_line());
    assert_eq!(
        lines[1],
        format!("{:<16}  {:>4} queued  oldest 12s", "pw", 2)
    );
    let bus = &lines[at(&lines, "  bus mars")];
    assert!(bus.contains("amd64") && bus.contains("member"), "{bus}");
    assert!(bus.contains("free 2 of 8 cpu, 2GiB of 6GiB"), "{bus}");
}

#[test]
fn an_empty_queues_field_prints_todays_layout_974() {
    let lines = queue_lines(&reply(Vec::new()));
    assert_eq!(
        lines,
        vec![
            first_line().to_string(),
            format!("{:<16}  {:>4} queued  oldest 12s", "pw", 2),
        ]
    );
}

#[test]
fn two_queues_print_two_blocks_default_first_then_by_name_974() {
    let lines = queue_lines(&reply(vec![
        block("default", 0, Vec::new()),
        block("bench", 100, Vec::new()),
        block("e2e", 50, Vec::new()),
    ]));
    assert_eq!(lines[0], first_line());
    let (default, bench, e2e) = (
        at(&lines, "queue default"),
        at(&lines, "queue bench"),
        at(&lines, "queue e2e"),
    );
    assert!(default < bench && bench < e2e, "{lines:#?}");
    let header = &lines[bench];
    for wanted in ["priority 100", "queued 2", "running 1", "oldest 5s"] {
        assert!(header.contains(wanted), "{header}");
    }
    let profile = at(&lines, "  profile bench-profile");
    assert!(profile > bench && profile < e2e, "{lines:#?}");
    let head = &lines[at(&lines, "  head")];
    assert!(
        head.contains(TICKET) && head.contains("default waits for a bus"),
        "{head}"
    );
    assert!(
        lines.iter().all(|l| !l.starts_with("pw ")),
        "the fleet-wide profile line is replaced by the per block ones: {lines:#?}"
    );
}

#[test]
fn a_lent_bus_prints_in_both_blocks_and_its_free_room_once_974() {
    let lender = block(
        "bench",
        100,
        vec![row(
            "colima",
            Arch::Arm64,
            Standing::Member,
            None,
            Some((3, 4)),
        )],
    );
    let borrower = block(
        "default",
        0,
        vec![
            row(
                "colima",
                Arch::Arm64,
                Standing::Lent,
                Some("bench"),
                Some((3, 4)),
            ),
            row("mars", Arch::Amd64, Standing::Member, None, Some((2, 2))),
        ],
    );
    let lines = queue_lines(&reply(vec![borrower, lender]));
    let (default, bench) = (at(&lines, "queue default"), at(&lines, "queue bench"));
    let in_default = lines[default..bench].iter().any(|l| {
        l.starts_with("  bus colima")
            && l.contains("lent by bench")
            && l.contains("free 3 of 8 cpu, 4GiB of 6GiB")
    });
    assert!(in_default, "{lines:#?}");
    let owner = lines[bench..]
        .iter()
        .find(|l| l.starts_with("  bus colima"))
        .expect("the lender block lists the bus");
    assert!(
        owner.contains("member") && !owner.contains("free 3"),
        "{owner}"
    );
    assert_eq!(
        lines
            .iter()
            .filter(|l| l.contains("free 3 of 8 cpu"))
            .count(),
        1,
        "{lines:#?}"
    );
}

#[test]
fn a_kept_bus_reads_kept_for_the_lender_and_prints_its_room_in_the_lender_block_only_974() {
    let lender = block(
        "bench",
        100,
        vec![row(
            "colima",
            Arch::Arm64,
            Standing::Member,
            None,
            Some((3, 4)),
        )],
    );
    let borrower = block(
        "default",
        0,
        vec![row(
            "colima",
            Arch::Arm64,
            Standing::Kept,
            Some("bench"),
            Some((3, 4)),
        )],
    );
    let lines = queue_lines(&reply(vec![borrower, lender]));
    let (default, bench) = (at(&lines, "queue default"), at(&lines, "queue bench"));
    let kept = lines[default..bench]
        .iter()
        .find(|l| l.starts_with("  bus colima"))
        .unwrap();
    assert!(
        kept.contains("kept for bench") && !kept.contains("free"),
        "{kept}"
    );
    let owner = lines[bench..]
        .iter()
        .find(|l| l.starts_with("  bus colima"))
        .unwrap();
    assert!(owner.contains("free 3 of 8 cpu, 4GiB of 6GiB"), "{owner}");
}

#[test]
fn a_row_without_a_free_figure_says_unknown_and_an_unknown_standing_still_prints_974() {
    let mut odd = row("mars", Arch::Amd64, Standing::Unknown, None, None);
    odd.running = 3;
    let lines = queue_lines(&reply(vec![
        block("default", 0, vec![odd]),
        block("bench", 1, Vec::new()),
    ]));
    let bus = &lines[at(&lines, "  bus mars")];
    assert!(bus.contains("free unknown of 8 cpu, 6GiB"), "{bus}");
    assert!(
        bus.contains("standing unknown") && bus.contains("running 3"),
        "{bus}"
    );
}

#[test]
fn an_older_coordinator_reply_and_a_bare_block_still_render_974() {
    let older: QueueResponse = serde_json::from_value(json!({
        "queued": 1, "outstanding": 0, "accepted_limit": 4, "per_project_limit": 2,
        "queue_timeout_seconds": 60, "startable_within_timeout": 1, "profiles": [],
        "head": null, "observed_at_ms": 1
    }))
    .unwrap();
    assert!(older.queues.is_empty());
    let lines = queue_lines(&older);
    assert_eq!(lines.len(), 1, "{lines:?}");

    let bare: QueueResponse = serde_json::from_value(json!({
        "queued": 1, "outstanding": 0, "accepted_limit": 4, "per_project_limit": 2,
        "queue_timeout_seconds": 60, "startable_within_timeout": 1, "profiles": [],
        "head": null, "observed_at_ms": 1,
        "queues": [
            {"name": "default", "priority": 0},
            {"name": "bench", "priority": 9, "buses": [{
                "bus": "m", "hostname": "m", "arch": "amd64", "availability": "ready",
                "standing": "borrowed_by_someone_new",
                "total": {"nano_cpus": 1000000000u64, "memory_bytes": 1073741824u64}
            }]}
        ]
    }))
    .unwrap();
    let lines = queue_lines(&bare);
    assert!(
        lines.iter().any(|l| l.starts_with("queue bench")),
        "{lines:#?}"
    );
    assert!(
        lines.iter().any(|l| l.contains("standing unknown")),
        "{lines:#?}"
    );
}

fn bus_json(id: &str, extra: Value) -> Value {
    let mut bus = json!({
        "id": id, "hostname": id, "platform": {"arch": "arm64"}, "eligible": true,
        "availability": "ready",
        "total": {"nano_cpus": 8_000_000_000u64, "memory_bytes": 6u64 << 30},
        "reserved": null, "observed_at_ms": 1
    });
    bus.as_object_mut()
        .unwrap()
        .extend(extra.as_object().unwrap().clone());
    bus
}

fn buses(list: Vec<Value>) -> BusesResponse {
    serde_json::from_value(json!({
        "buses": list, "observed_at_ms": 1, "backend_healthy": true, "backend_error": null
    }))
    .unwrap()
}

#[test]
fn the_buses_list_prints_queues_and_lent_to_where_it_printed_only_bench_passengers_974() {
    let reply = buses(vec![
        bus_json(
            "colima",
            json!({
                "labels": ["bench"], "exclusive": ["bench"],
                "queues": [{"queue": "bench", "standing": "member"}],
                "lent_to": ["default"]
            }),
        ),
        bus_json(
            "plain",
            json!({"queues": [
                {"queue": "default", "standing": "member"},
                {"queue": "bench", "standing": "kept", "lent_by": "bench"}
            ]}),
        ),
    ]);
    let lines = bus_lines(&reply);
    let colima = lines.iter().find(|l| l.starts_with("colima")).unwrap();
    assert!(colima.contains("queues bench"), "{colima}");
    assert!(colima.contains("lent to default"), "{colima}");
    assert!(!colima.contains("only bench passengers"), "{colima}");
    let plain = lines.iter().find(|l| l.starts_with("plain")).unwrap();
    assert!(
        plain.contains("queues default, bench (kept for bench)"),
        "{plain}"
    );
}

#[test]
fn an_older_coordinator_bus_keeps_the_only_bench_passengers_wording_974() {
    let lines = bus_lines(&buses(vec![bus_json(
        "colima",
        json!({"labels": ["bench"], "exclusive": ["bench"]}),
    )]));
    let colima = lines.iter().find(|l| l.starts_with("colima")).unwrap();
    assert!(colima.contains("only bench passengers"), "{colima}");
    assert!(!colima.contains("queues"), "{colima}");
}

fn passenger(queue: Option<&str>) -> PassengerStatus {
    let mut status = json!({
        "id": TICKET, "state": "pending_capacity", "reason": null,
        "trip": {
            "id": "0195f000-0000-7000-8000-000000000002", "number": 1,
            "state": "pending_capacity", "bus_id": null, "created_at_ms": 0,
            "started_at_ms": null, "finished_at_ms": null, "outcome": null
        },
        "request": {
            "argv": ["cargo", "test"], "image": "rust",
            "resources": {"nano_cpus": 1_000_000_000u64, "memory_bytes": 1u64 << 30},
            "execution_timeout_seconds": 600, "idempotency_key": "k"
        },
        "principal": "alice", "created_at_ms": 0, "updated_at_ms": 0
    });
    if let Some(queue) = queue {
        status["queue"] = json!(queue);
    }
    serde_json::from_value(status).unwrap()
}

fn page(passengers: Vec<PassengerStatus>) -> ListPage {
    ListPage {
        passengers,
        next_cursor: None,
        observed_at_ms: 1,
        buses: Vec::new(),
    }
}

#[test]
fn list_and_status_show_the_queue_name_and_stay_as_they_were_for_the_default_queue_974() {
    let named = list_lines(&page(vec![passenger(Some("bench")), passenger(None)]));
    assert!(named[0].contains("QUEUE"), "{}", named[0]);
    assert!(named[1].contains("bench"), "{}", named[1]);
    assert!(named[2].contains("default"), "{}", named[2]);

    let plain = list_lines(&page(vec![passenger(None)]));
    assert!(!plain[0].contains("QUEUE"), "{}", plain[0]);

    let described = describe_lines(&passenger(Some("bench")));
    assert!(
        described.iter().any(|l| l == "queue    bench"),
        "{described:#?}"
    );
    let unnamed = describe_lines(&passenger(None));
    assert!(
        unnamed.iter().all(|l| !l.starts_with("queue")),
        "{unnamed:#?}"
    );
}

#[test]
fn two_queues_still_print_the_head_of_the_queue_with_its_scores_and_blockers_974() {
    let mut two = reply(vec![
        block("default", 0, Vec::new()),
        block("bench", 100, Vec::new()),
    ]);
    two.head = Some(
        serde_json::from_value(json!({
            "queue_position": 1,
            "buses": [
                {"bus": "mars", "blockers": [{"kind": "cpu", "wanted_nano_cpus": 4_000_000_000u64, "free_nano_cpus": 1_000_000_000u64}]},
                {"bus": "colima", "blockers": [], "score": {"room_permille": 500, "total_permille": 400}}
            ]
        }))
        .unwrap(),
    );
    let lines = queue_lines(&two);
    let head = at(&lines, "head of the queue:");
    assert!(head > at(&lines, "queue bench"), "{lines:#?}");
    let mars = &lines[at(&lines, "bus     mars:")];
    assert!(mars.contains("cpu"), "{mars}");
    let colima = &lines[at(&lines, "bus     colima:")];
    assert!(colima.contains("score 400"), "{colima}");
}

#[test]
fn a_bus_in_default_only_and_lent_to_nobody_prints_no_queues_and_the_rest_is_two_spaces_apart_974()
{
    let lines = bus_lines(&buses(vec![
        bus_json(
            "solo",
            json!({"queues": [{"queue": "default", "standing": "member"}]}),
        ),
        bus_json(
            "split",
            json!({"queues": [{"queue": "bench", "standing": "member"}]}),
        ),
    ]));
    let solo = lines.iter().find(|l| l.starts_with("solo")).unwrap();
    assert!(!solo.contains("queues"), "{solo}");
    let split = lines.iter().find(|l| l.starts_with("split")).unwrap();
    assert!(split.contains("  queues bench"), "{split}");
}
