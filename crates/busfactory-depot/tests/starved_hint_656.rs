#[path = "common/runner_rig.rs"]
mod rig;

use busfactory_depot_core::report::Termination;
use busfactory_depot_core::PassengerRequest;
use rig::{operator, request, rig, Rig, GIB};

const MIB: u64 = 1 << 20;

fn wanted(key: &str) -> PassengerRequest {
    let mut wanted = request(key, &[]);
    wanted.profile = Some("p".into());
    wanted
}

async fn ran(rig: &Rig, key: &str, peak: u64) {
    let a = rig.start(wanted(key)).await;
    let mut report = a.exited(rig, 0);
    report.peak_memory_bytes = Some(peak);
    rig.report(&a, &report).await;
    rig.finish(&a, 0).await;
}

async fn starved(rig: &Rig, key: &str, percent: u32) {
    let a = rig.start(wanted(key)).await;
    let mut report = a.exited(rig, 137);
    report.termination = Termination::MemoryStarved;
    report.peak_memory_bytes = Some(GIB);
    report.memory_stall_percent = Some(percent);
    rig.report(&a, &report).await;
    rig.finish(&a, 137).await;
}

#[tokio::test]
async fn a_run_that_was_starved_makes_the_hint_ask_for_more_memory() {
    let rig = rig().await;
    for key in ["1", "2", "3"] {
        ran(&rig, key, 600 * MIB).await;
    }
    starved(&rig, "4", 70).await;
    let hint = rig
        .coordinator
        .submit(&operator(), &wanted("5"))
        .unwrap()
        .hint
        .unwrap();
    assert!(hint.contains("starved of memory"), "{hint}");
    assert!(hint.contains("70%"), "{hint}");
    assert!(hint.contains("ask for more"), "{hint}");
}

#[tokio::test]
async fn a_starved_peak_is_not_taken_for_what_the_passenger_needed() {
    let rig = rig().await;
    for key in ["1", "2", "3"] {
        starved(&rig, key, 80).await;
    }
    let hint = rig
        .coordinator
        .submit(&operator(), &wanted("4"))
        .unwrap()
        .hint
        .unwrap();
    assert!(!hint.contains("peaked at"), "{hint}");
    assert!(hint.contains("starved of memory"), "{hint}");
}

#[tokio::test]
async fn a_heavy_stall_that_still_finished_does_not_count_as_a_normal_sample() {
    let rig = rig().await;
    for key in ["1", "2", "3"] {
        let a = rig.start(wanted(key)).await;
        let mut report = a.exited(&rig, 0);
        report.peak_memory_bytes = Some(GIB);
        report.memory_stall_percent = Some(60);
        rig.report(&a, &report).await;
        rig.finish(&a, 0).await;
    }
    let hint = rig
        .coordinator
        .submit(&operator(), &wanted("4"))
        .unwrap()
        .hint;
    assert!(
        hint.as_deref().is_none_or(|h| !h.contains("peaked at")),
        "{hint:?}"
    );
}
