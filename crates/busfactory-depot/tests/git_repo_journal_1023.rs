#[path = "common/fleet_rig.rs"]
mod fleet_rig;

use fleet_rig::{alice, fleet, request, size};

#[test]
fn the_coordinator_journals_the_repo_and_returns_it_with_the_passenger_1023() {
    let f = fleet(&[("mars", size(4, 8))]);
    let ticket = f
        .coordinator
        .submit_from(&alice(), &request("repo-1023", 1), Some("spdrman/widgets"))
        .unwrap()
        .ticket_id;
    let status = serde_json::to_value(f.coordinator.status(&alice(), ticket).unwrap()).unwrap();
    assert_eq!(status["git_repo"], "spdrman/widgets");
}

#[test]
fn a_submit_without_a_repo_leaves_the_field_out_of_the_reply_1023() {
    let f = fleet(&[("mars", size(4, 8))]);
    let ticket = f
        .coordinator
        .submit(&alice(), &request("plain-1023", 1))
        .unwrap()
        .ticket_id;
    let status = serde_json::to_value(f.coordinator.status(&alice(), ticket).unwrap()).unwrap();
    assert!(status.get("git_repo").is_none());
}
