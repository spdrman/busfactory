#![cfg(target_os = "linux")]

mod common;

use common::*;

#[test]
fn a_job_with_room_is_granted_at_once_and_says_nothing_else_859() {
    let rig = Rig::new();
    let alpha = rig.project("alpha");
    rig.machine("slots = 2", &[&alpha]);
    rig.on(&alpha);
    let mut job = rig.spawn(&alpha, "build PA", "crate tiny", "compile");
    job.wait_granted();
    assert_eq!(job.raw, ["granted"]);
    assert_eq!(rig.active(), 1);
    assert_eq!(job.exit(), 0);
    assert_eq!(rig.active(), 0);
    assert_eq!(job.stderr(), "");
}

#[test]
fn a_waiting_job_says_why_once_and_the_ledger_shows_it_queued_859() {
    let rig = Rig::new();
    let alpha = rig.project("alpha");
    rig.machine("slots = 1", &[&alpha]);
    rig.on(&alpha);
    let mut first = rig.spawn(&alpha, "build PA", "crate one", "compile");
    first.wait_granted();
    let mut second = rig.spawn(&alpha, "build PA", "crate two", "compile");
    assert!(second.still_waiting());
    until("the second job to be queued", || rig.queued() == 1);
    assert_eq!(rig.active(), 1);
    assert_eq!(second.notes, ["rigyard: waiting for a slot, 1 of 1 in use"]);
    first.close();
    second.wait_granted();
    assert_eq!(second.notes.len(), 1);
    assert_eq!(second.exit(), 0);
    assert_eq!(first.exit(), 0);
    assert_eq!(rig.active(), 0);
}

#[test]
fn jobs_of_one_project_and_agent_are_granted_in_the_order_they_came_859() {
    let rig = Rig::new();
    let alpha = rig.project("alpha");
    rig.machine("slots = 1", &[&alpha]);
    rig.on(&alpha);
    let mut one = rig.spawn(&alpha, "build PA", "crate one", "compile");
    one.wait_granted();
    let mut two = rig.spawn(&alpha, "build PA", "crate two", "compile");
    until("two to be queued", || rig.queued() == 1);
    let mut three = rig.spawn(&alpha, "build PA", "crate three", "compile");
    until("three to be queued", || rig.queued() == 2);
    one.close();
    two.wait_granted();
    assert!(three.still_waiting());
    two.close();
    three.wait_granted();
}

#[test]
fn two_projects_share_one_limit_and_are_granted_in_the_order_they_came_859() {
    let rig = Rig::new();
    let alpha = rig.project("alpha");
    let beta = rig.project("beta");
    rig.machine("slots = 1", &[&alpha, &beta]);
    rig.on(&alpha);
    rig.on(&beta);
    let mut held = rig.spawn(&alpha, "build PA", "crate held", "compile");
    held.wait_granted();
    let mut first_beta = rig.spawn(&beta, "build PB", "crate other", "compile");
    until("beta to be queued", || rig.queued() == 1);
    let mut later_alpha = rig.spawn(&alpha, "build PA", "crate again", "compile");
    until("alpha to be queued", || rig.queued() == 2);
    held.close();
    first_beta.wait_granted();
    assert!(later_alpha.still_waiting());
    assert_eq!(rig.active(), 1);
    first_beta.close();
    later_alpha.wait_granted();
}

#[test]
fn raising_slots_while_a_job_waits_lets_it_in_without_anybody_leaving_859() {
    let rig = Rig::new();
    let alpha = rig.project("alpha");
    rig.machine("slots = 1", &[&alpha]);
    rig.on(&alpha);
    let mut one = rig.spawn(&alpha, "build PA", "crate one", "compile");
    one.wait_granted();
    let mut two = rig.spawn(&alpha, "build PA", "crate two", "compile");
    assert!(two.still_waiting());
    rig.machine("slots = 2", &[&alpha]);
    two.wait_granted();
    assert_eq!(rig.active(), 2);
}

#[test]
fn lowering_slots_touches_nothing_running_and_holds_new_jobs_back_859() {
    let rig = Rig::new();
    let alpha = rig.project("alpha");
    rig.machine("slots = 2", &[&alpha]);
    rig.on(&alpha);
    let mut one = rig.spawn(&alpha, "build PA", "crate one", "compile");
    let mut two = rig.spawn(&alpha, "build PA", "crate two", "compile");
    one.wait_granted();
    two.wait_granted();
    rig.machine("slots = 1", &[&alpha]);
    let mut three = rig.spawn(&alpha, "build PA", "crate three", "compile");
    assert!(three.still_waiting());
    assert_eq!(rig.active(), 2, "{}", rig.dump());
    assert_eq!(
        three.notes,
        ["rigyard: the limit is 1 and 2 slots are in use, so nothing new starts until fewer than 1 run"]
    );
    one.close();
    assert!(three.still_waiting());
    two.close();
    three.wait_granted();
}

#[test]
fn zero_slots_means_one_slot_for_each_core_as_it_does_natively_859() {
    let rig = Rig::new();
    let alpha = rig.project("alpha");
    rig.machine("slots = 0", &[&alpha]);
    rig.on(&alpha);
    let cores = std::thread::available_parallelism().unwrap().get();
    assert!(cores <= 64, "this test starts one process for each core");
    let mut running: Vec<_> = (0..cores)
        .map(|n| rig.spawn(&alpha, "build PA", &format!("crate c{n}"), "compile"))
        .collect();
    for job in &mut running {
        job.wait_granted();
    }
    assert_eq!(rig.active(), cores);
    let mut extra = rig.spawn(&alpha, "build PA", "crate extra", "compile");
    assert!(extra.still_waiting());
    running[0].close();
    extra.wait_granted();
}

#[test]
fn a_job_whose_slot_goes_away_while_it_waits_is_cancelled_859() {
    let rig = Rig::new();
    let alpha = rig.project("alpha");
    rig.machine("slots = 1", &[&alpha]);
    rig.on(&alpha);
    let mut one = rig.spawn(&alpha, "build PA", "crate one", "compile");
    one.wait_granted();
    let mut two = rig.spawn(&alpha, "build PA", "crate two", "compile");
    until("two to be queued", || rig.queued() == 1);
    assert_eq!(two.exit(), 0);
    assert!(!two.granted);
    assert_eq!(rig.events("CANCEL"), 1);
    assert_eq!(rig.queued(), 0);
    one.close();
    until("one to release", || rig.active() == 0);
}

#[test]
fn a_holder_killed_for_good_frees_its_place_for_the_next_job_859() {
    let rig = Rig::new();
    let alpha = rig.project("alpha");
    rig.machine("slots = 1", &[&alpha]);
    rig.on(&alpha);
    let mut one = rig.spawn(&alpha, "build PA", "crate one", "compile");
    one.wait_granted();
    one.child.kill().unwrap();
    one.child.wait().unwrap();
    assert_eq!(rig.active(), 1);
    let mut two = rig.spawn(&alpha, "build PA", "crate two", "compile");
    two.wait_granted();
    assert_eq!(rig.events("RELEASE"), 1);
    assert_eq!(rig.active(), 1);
}

#[test]
fn a_waiter_killed_for_good_does_not_block_those_behind_it_859() {
    let rig = Rig::new();
    let alpha = rig.project("alpha");
    rig.machine("slots = 1", &[&alpha]);
    rig.on(&alpha);
    let mut one = rig.spawn(&alpha, "build PA", "crate one", "compile");
    one.wait_granted();
    let mut dead = rig.spawn(&alpha, "build PA", "crate dead", "compile");
    until("the dead one to be queued", || rig.queued() == 1);
    dead.child.kill().unwrap();
    dead.child.wait().unwrap();
    let mut three = rig.spawn(&alpha, "build PA", "crate three", "compile");
    until("three to be submitted", || rig.events("SUBMIT") == 3);
    one.close();
    three.wait_granted();
    assert_eq!(rig.events("CANCEL"), 1);
}

#[test]
fn a_project_that_is_not_switched_on_is_granted_at_once_and_leaves_no_file_859() {
    let rig = Rig::new();
    let alpha = rig.project("alpha");
    let beta = rig.project("beta");
    rig.machine("slots = 1", &[&alpha, &beta]);
    rig.on(&alpha);
    let mut job = rig.spawn(&beta, "build PB", "crate tiny", "compile");
    job.wait_granted();
    assert_eq!(job.raw, ["granted"]);
    assert_eq!(rig.active(), 0);
    assert_eq!(job.exit(), 0);
    assert_eq!(rig.events("SUBMIT"), 0);
}

#[test]
fn a_ledger_that_cannot_be_opened_leaves_the_job_to_native_admission_and_says_so_859() {
    let rig = Rig::new();
    let alpha = rig.project("alpha");
    rig.machine("slots = 1", &[&alpha]);
    rig.on(&alpha);
    std::fs::create_dir_all(rig.state().join("ledger.sqlite")).unwrap();
    let mut job = rig.spawn(&alpha, "build PA", "crate tiny", "compile");
    job.wait_granted();
    assert_eq!(job.notes.len(), 1, "{:?}", job.raw);
    assert!(
        job.notes[0]
            .starts_with("rigyard: the ledger cannot be used, so this runs on native admission: "),
        "{:?}",
        job.notes
    );
    assert_eq!(job.exit(), 0);
}

#[test]
fn a_term_signal_releases_what_the_job_holds_and_cancels_what_it_waits_for_859() {
    let rig = Rig::new();
    let alpha = rig.project("alpha");
    rig.machine("slots = 1", &[&alpha]);
    rig.on(&alpha);
    let mut one = rig.spawn(&alpha, "build PA", "crate one", "compile");
    one.wait_granted();
    let mut two = rig.spawn(&alpha, "build PA", "crate two", "compile");
    until("two to be queued", || rig.queued() == 1);
    let term = |pid: u32| {
        assert!(std::process::Command::new("kill")
            .args(["-TERM", &pid.to_string()])
            .status()
            .unwrap()
            .success());
    };
    term(two.pid());
    assert_eq!(two.exit(), 0);
    assert_eq!(rig.events("CANCEL"), 1);
    term(one.pid());
    assert_eq!(one.exit(), 0);
    assert_eq!(rig.active(), 0);
}

#[test]
fn the_registry_names_who_waits_and_who_holds_and_forgets_them_859() {
    let rig = Rig::new();
    let alpha = rig.project("alpha");
    rig.machine("slots = 1", &[&alpha]);
    rig.on(&alpha);
    let mut one = rig.spawn(&alpha, "build PA", "crate one", "compile");
    one.wait_granted();
    let mut two = rig.spawn(&alpha, "build PB", "test two of tiny", "test");
    until("two to be queued", || rig.queued() == 1);
    let mut held = busfactory_rigyard_wf::holders::list(&rig.state());
    held.sort_by(|a, b| a.what.cmp(&b.what));
    assert_eq!(held.len(), 2);
    assert_eq!(held[0].what, "crate one");
    assert_eq!(held[0].kind, "compile");
    assert_eq!(held[0].agent, "build PA");
    assert_eq!(held[0].pid, one.pid());
    assert_eq!(held[1].what, "test two of tiny");
    assert_eq!(held[1].kind, "test");
    assert!(held.iter().all(|h| h.is_alive()));
    one.close();
    two.wait_granted();
    one.exit();
    two.exit();
    assert!(busfactory_rigyard_wf::holders::list(&rig.state()).is_empty());
}

#[test]
fn status_names_who_holds_and_who_waits_859() {
    let rig = Rig::new();
    let alpha = rig.project("alpha");
    rig.machine("slots = 1\nreserve_gb = 0", &[&alpha]);
    rig.on(&alpha);
    let mut one = rig.spawn(&alpha, "build PA", "crate one", "compile");
    one.wait_granted();
    let mut two = rig.spawn(&alpha, "build PB", "crate two", "compile");
    until("two to be queued", || rig.queued() == 1);
    let mut command = std::process::Command::new(CLI);
    rig.env(&mut command);
    let out = command.arg("status").output().unwrap();
    assert!(out.status.success());
    let text = String::from_utf8_lossy(&out.stdout).to_string();
    let root = alpha.display();
    let held = format!(
        "holding: crate one for {root} (agent \"build PA\", process {})",
        one.pid()
    );
    let waits = format!(
        "waiting (waiting for a slot, 1 of 1 in use): crate two for {root} (agent \"build PB\", process {})",
        two.pid()
    );
    assert!(text.contains(&held), "{text}");
    assert!(text.contains(&waits), "{text}");
    assert!(text.contains(&format!("switched on: {root}")), "{text}");
    assert!(text.contains("slots: 1"), "{text}");
    one.close();
    two.wait_granted();
}
