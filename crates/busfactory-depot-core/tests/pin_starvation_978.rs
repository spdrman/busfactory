#[path = "pin_978/model.rs"]
mod model;

use model::{dispatch, run, Bus, Cand, Holder, Job, Want, DRAIN_AFTER, MARGIN, STARVATION};

const MARS: usize = 0;

fn mars(cpu: u32) -> Bus {
    Bus {
        arch: "amd64",
        cpu,
        heavy_slots: 3,
        outside_cpu: 0,
    }
}

fn arm(cpu: u32) -> Bus {
    Bus {
        arch: "arm64",
        cpu,
        heavy_slots: 3,
        outside_cpu: 0,
    }
}

fn held(bus: usize, cpu: u32, heavy: u32, timeout: i64) -> Holder {
    Holder {
        bus,
        want: Want { cpu, heavy },
        started_at: Some(0),
        placed_at: 0,
        timeout,
    }
}

fn cand(id: u32, arch: &'static str, cpu: u32, heavy: u32, timeout: i64, arrived: i64) -> Cand {
    Cand {
        id,
        arch,
        want: Want { cpu, heavy },
        timeout,
        high: false,
        arrived,
    }
}

#[test]
fn an_amd64_big_passenger_behind_a_waiting_arm64_head_is_protected_on_mars_978() {
    let buses = [mars(16), arm(8)];
    let holders = [held(MARS, 8, 0, 3600), held(1, 8, 0, 3600)];
    let queue = [
        cand(1, "arm64", 4, 0, 600, 0),
        cand(2, "amd64", 12, 0, 600, 1),
        cand(3, "amd64", 6, 0, 7200, 2),
    ];
    let plan = dispatch(true, &buses, &holders, &queue, 10);
    assert_eq!(
        plan.pin_of(2),
        Some((MARS, 3600 + MARGIN)),
        "big passenger 2 is not pinned to MARS"
    );
    assert_eq!(
        plan.bus_of(3),
        None,
        "small passenger 3 boarded MARS although it ends after the guaranteed start of passenger 2"
    );
}

#[test]
fn a_heavy_small_passenger_does_not_take_the_slot_a_heavy_head_needs_978() {
    let buses = [mars(32)];
    let holders = [held(MARS, 4, 1, 7200), held(MARS, 4, 1, 7200)];
    let queue = [
        cand(1, "amd64", 4, 2, 600, 0),
        cand(2, "amd64", 2, 1, 9000, 1),
    ];
    let plan = dispatch(true, &buses, &holders, &queue, 10);
    assert_eq!(
        plan.bus_of(2),
        None,
        "heavy passenger 2 took the free heavy slot that heavy head 1 waits for"
    );
    assert_eq!(
        plan.pin_of(1),
        Some((MARS, 7200 + MARGIN)),
        "heavy head 1 start is not counted from the heavy slots"
    );
}

#[test]
fn a_head_is_promised_its_hard_end_plus_the_stop_margin_without_the_report_grace_978() {
    let buses = [mars(16)];
    let holders = [held(MARS, 8, 0, 1200)];
    let queue = [
        cand(1, "amd64", 12, 0, 600, 0),
        cand(2, "amd64", 6, 0, 1100, 1),
    ];
    let plan = dispatch(true, &buses, &holders, &queue, 10);
    assert_eq!(
        plan.pin_of(1),
        Some((MARS, 1200 + MARGIN)),
        "head 1 start is promised too late"
    );
    assert_eq!(
        plan.bus_of(2),
        Some(MARS),
        "passenger 2 ends before the head starts and must board"
    );
}

#[test]
fn a_placed_passenger_that_has_not_started_does_not_slide_the_head_start_978() {
    let buses = [mars(16)];
    let pulling = Holder {
        bus: MARS,
        want: Want { cpu: 8, heavy: 0 },
        started_at: None,
        placed_at: 0,
        timeout: 1800,
    };
    let holders = [held(MARS, 4, 0, 3600), pulling];
    let queue = [cand(1, "amd64", 12, 0, 600, 0)];
    let first = dispatch(true, &buses, &holders, &queue, 0)
        .pin_of(1)
        .map(|p| p.1);
    let later = dispatch(true, &buses, &holders, &queue, 300)
        .pin_of(1)
        .map(|p| p.1);
    assert!(first.is_some(), "head 1 got no pin");
    assert!(
        later <= first,
        "head start slid from {first:?} to {later:?} while its holder pulled an image"
    );
}

#[test]
fn a_normal_passenger_behind_a_stream_of_high_priority_ones_starts_within_an_hour_plus_one_bound_978(
) {
    let buses = [mars(8)];
    let mut jobs: Vec<Job> = Vec::new();
    let mut at = 0;
    while at < 6 * 3600 {
        let mut c = cand(jobs.len() as u32, "amd64", 8, 0, 600, at);
        c.high = true;
        jobs.push(Job {
            cand: c,
            run: 600,
            big: false,
        });
        at += 400;
    }
    let normal = jobs.len() as u32;
    jobs.push(Job {
        cand: cand(normal, "amd64", 8, 0, 600, 100),
        run: 300,
        big: false,
    });
    jobs.sort_by_key(|j| j.cand.arrived);
    let target = jobs.iter().position(|j| j.cand.id == normal).unwrap();
    for (i, j) in jobs.iter_mut().enumerate() {
        j.cand.id = i as u32;
    }
    let recs = run(true, &buses, &jobs, 6 * 3600);
    let started = recs[target].start;
    let limit = 100 + STARVATION + 600 + MARGIN;
    assert!(
        matches!(started, Some(s) if s <= limit),
        "normal passenger waited past {limit} s behind high priority arrivals, start {started:?}"
    );
}

#[test]
fn room_held_outside_the_depot_lets_small_passengers_run_at_first_then_only_what_fits_beside_the_head_978(
) {
    let mut bus = mars(16);
    bus.outside_cpu = 2;
    let buses = [bus];
    let head = cand(1, "amd64", 15, 0, 600, 0);
    let small = cand(2, "amd64", 2, 0, 300, 1000);
    let early = dispatch(true, &buses, &[], &[head.clone(), small.clone()], 60);
    assert_eq!(
        early.bus_of(2),
        Some(MARS),
        "before the drain the bus still takes small passengers"
    );
    let late_at = DRAIN_AFTER + 100;
    let late = dispatch(true, &buses, &[], &[head, small], late_at);
    assert_eq!(
        late.bus_of(2),
        None,
        "after {DRAIN_AFTER} s only passengers that fit beside head 1 may board, passenger 2 does not"
    );
}
