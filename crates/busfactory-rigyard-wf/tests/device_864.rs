#![cfg(target_os = "linux")]

mod common;

use std::fs;
use std::path::Path;

use busfactory_rigyard_wf::holders;
use common::*;

const DEVICES: &str =
    "[project]\nname = \"p\"\n[[device]]\nname = \"phone\"\n[[device]]\nname = \"board\"\n";

fn with_devices(rig: &Rig, name: &str) -> std::path::PathBuf {
    let root = rig.project(name);
    fs::write(root.join("wave-factory.toml"), DEVICES).unwrap();
    root
}

fn hold(rig: &Rig, root: &Path, who: &str, device: &str) -> Admit {
    rig.spawn_for(root, who, &format!("device {device}"), "device", device)
}

#[test]
fn a_held_device_blocks_a_second_hold_and_the_note_names_the_device_and_the_holder_864() {
    let rig = Rig::new();
    let alpha = with_devices(&rig, "alpha");
    rig.machine("slots = 2", &[&alpha]);
    rig.on(&alpha);
    let mut first = hold(&rig, &alpha, "lane A", "phone");
    first.wait_granted();
    let mut second = hold(&rig, &alpha, "lane B", "phone");
    assert!(second.still_waiting());
    until("the second hold to be queued", || rig.queued() == 1);
    assert_eq!(rig.active(), 1);
    assert_eq!(second.notes.len(), 1);
    assert!(
        second.notes[0].contains("waiting for device"),
        "{:?}",
        second.notes
    );
    assert!(
        second.notes[0].contains("alpha#phone"),
        "{:?}",
        second.notes
    );
    assert!(second.notes[0].contains("held by"), "{:?}", second.notes);
    first.close();
    second.wait_granted();
    assert_eq!(rig.active(), 1);
    println!(
        "EVIDENCE device_blocked: {}",
        second.notes[0].replace(alpha.to_str().unwrap(), "<alpha>")
    );
    assert_eq!(second.exit(), 0);
    assert_eq!(first.exit(), 0);
    assert_eq!(rig.active(), 0);
    assert!(rig
        .ledger()
        .hosts(0)
        .unwrap()
        .iter()
        .all(|h| h.devices_held.is_empty()));
}

#[test]
fn two_different_devices_are_held_at_the_same_time_864() {
    let rig = Rig::new();
    let alpha = with_devices(&rig, "alpha");
    rig.machine("slots = 2", &[&alpha]);
    rig.on(&alpha);
    let mut phone = hold(&rig, &alpha, "lane A", "phone");
    let mut board = hold(&rig, &alpha, "lane B", "board");
    phone.wait_granted();
    board.wait_granted();
    assert_eq!(rig.active(), 2);
    let held: usize = rig
        .ledger()
        .hosts(0)
        .unwrap()
        .iter()
        .map(|h| h.devices_held.len())
        .sum();
    assert_eq!(held, 2);
}

#[test]
fn the_same_device_name_in_two_projects_is_two_devices_864() {
    let rig = Rig::new();
    let alpha = with_devices(&rig, "alpha");
    let beta = with_devices(&rig, "beta");
    rig.machine("slots = 2", &[&alpha, &beta]);
    rig.on(&alpha);
    rig.on(&beta);
    let mut one = hold(&rig, &alpha, "lane A", "phone");
    one.wait_granted();
    let mut two = hold(&rig, &beta, "lane B", "phone");
    two.wait_granted();
    assert_eq!(rig.active(), 2);
}

#[test]
fn a_device_hold_counts_as_one_slot_and_the_command_inside_it_is_admitted_beside_it_864() {
    let rig = Rig::new();
    let alpha = with_devices(&rig, "alpha");
    rig.machine("slots = 2", &[&alpha]);
    rig.on(&alpha);
    let mut device = hold(&rig, &alpha, "lane A", "phone");
    device.wait_granted();
    let mut compile = rig.spawn(&alpha, "lane A", "crate tiny", "compile");
    compile.wait_granted();
    assert_eq!(rig.active(), 2);
    let in_use: u32 = rig
        .ledger()
        .hosts(0)
        .unwrap()
        .iter()
        .map(|h| h.slots_in_use)
        .sum();
    assert_eq!(in_use, 2);
}

#[test]
fn with_one_slot_a_command_waits_behind_the_device_hold_and_says_why_864() {
    let rig = Rig::new();
    let alpha = with_devices(&rig, "alpha");
    rig.machine("slots = 1", &[&alpha]);
    rig.on(&alpha);
    let mut device = hold(&rig, &alpha, "lane A", "phone");
    device.wait_granted();
    let mut compile = rig.spawn(&alpha, "lane A", "crate tiny", "compile");
    assert!(compile.still_waiting());
    assert_eq!(
        compile.notes,
        ["rigyard: waiting for a slot, 1 of 1 in use"]
    );
    device.close();
    compile.wait_granted();
}

#[test]
fn a_job_without_a_device_never_waits_for_a_held_device_864() {
    let rig = Rig::new();
    let alpha = with_devices(&rig, "alpha");
    rig.machine("slots = 2", &[&alpha]);
    rig.on(&alpha);
    let mut device = hold(&rig, &alpha, "lane A", "phone");
    device.wait_granted();
    let mut compile = rig.spawn(&alpha, "lane B", "crate tiny", "compile");
    compile.wait_granted();
    assert!(compile.notes.is_empty());
}

#[test]
fn a_device_holder_killed_for_good_frees_the_device_for_the_next_one_864() {
    let rig = Rig::new();
    let alpha = with_devices(&rig, "alpha");
    rig.machine("slots = 2", &[&alpha]);
    rig.on(&alpha);
    let mut first = hold(&rig, &alpha, "lane A", "phone");
    first.wait_granted();
    first.child.kill().unwrap();
    first.child.wait().unwrap();
    let mut next = hold(&rig, &alpha, "lane B", "phone");
    next.wait_granted();
    assert_eq!(rig.active(), 1);
}

#[test]
fn the_registry_tells_a_waiting_hold_from_a_granted_one_864() {
    let rig = Rig::new();
    let alpha = with_devices(&rig, "alpha");
    rig.machine("slots = 2", &[&alpha]);
    rig.on(&alpha);
    let mut first = hold(&rig, &alpha, "lane A", "phone");
    first.wait_granted();
    let mut second = hold(&rig, &alpha, "lane B", "phone");
    until("the second hold to be queued", || rig.queued() == 1);
    let mut listed = holders::list(&rig.state());
    listed.sort_by_key(|h| h.since);
    assert_eq!(listed.len(), 2);
    assert!(listed.iter().all(|h| h.since > 0));
    let waiting: Vec<_> = listed.iter().filter(|h| !h.granted).collect();
    assert_eq!(waiting.len(), 1);
    assert_eq!(waiting[0].agent, "lane B");
    assert_eq!(waiting[0].pid, second.pid());
    let granted: Vec<_> = listed.iter().filter(|h| h.granted).collect();
    assert_eq!(granted.len(), 1);
    assert_eq!(granted[0].pid, first.pid());
}

#[test]
fn a_device_the_project_does_not_list_is_named_and_left_to_wave_factorys_own_hold_864() {
    let rig = Rig::new();
    let alpha = with_devices(&rig, "alpha");
    rig.machine("slots = 2", &[&alpha]);
    rig.on(&alpha);
    let mut job = hold(&rig, &alpha, "lane A", "printer");
    job.wait_granted();
    assert_eq!(job.notes.len(), 1);
    assert!(job.notes[0].contains("printer"), "{:?}", job.notes);
    assert!(job.notes[0].contains("native admission"), "{:?}", job.notes);
    assert_eq!(rig.active(), 0);
}

#[test]
fn a_project_that_is_not_switched_on_reserves_nothing_864() {
    let rig = Rig::new();
    let alpha = with_devices(&rig, "alpha");
    rig.machine("slots = 2", &[&alpha]);
    let mut job = hold(&rig, &alpha, "lane A", "phone");
    job.wait_granted();
    assert_eq!(job.raw, ["granted"]);
    assert!(!rig.state().join("ledger.sqlite").exists());
}
