mod common;

use std::collections::BTreeMap;
use std::fs;
use std::path::Path;
use std::process::Command;
use std::thread::sleep;
use std::time::{Duration, Instant};

use busfactory_rigyard_admission::model::{Limits, ProbeResult, Status};
use busfactory_rigyard_admission::Ledger;
use common::*;

const ROLE: &str = "RIGYARD_ADMISSION_WORKER";
const LOOPER: &str = "RIGYARD_ADMISSION_LOOPER";

fn worker_main(dir: &Path, index: u128, jobs: u128, mem: u64) {
    let mut ledger = Ledger::open(&dir.join("admission.sqlite")).unwrap();
    let witness = dir.join("witness");
    let mut most_seen = 0usize;
    for k in 0..jobs {
        let n = index * 1000 + k + 1;
        let mut s = want(n, &format!("p{}", index % 2), CPU, mem);
        s.who = who(&format!("p{}", index % 2), &format!("w{index}"), "");
        ledger.submit(&s, 1).unwrap();
        let reservation = loop {
            ledger.admit(1).unwrap();
            if let Status::Admitted(a) = ledger.status(jid(n), 1, 1).unwrap() {
                break a.reservation_id;
            }
            sleep(Duration::from_millis(1));
        };
        let marker = witness.join(n.to_string());
        fs::write(&marker, b"").unwrap();
        most_seen = most_seen.max(fs::read_dir(&witness).unwrap().count());
        if k == 0 {
            while !dir.join("gate").exists() {
                sleep(Duration::from_millis(1));
            }
        }
        sleep(Duration::from_millis(2));
        fs::remove_file(&marker).unwrap();
        ledger.release(&reservation, 1).unwrap();
    }
    fs::write(dir.join(format!("seen-{index}")), most_seen.to_string()).unwrap();
}

fn looper_main(dir: &Path, index: u128) {
    let mut ledger = Ledger::open(&dir.join("admission.sqlite")).unwrap();
    let mut n = 0u128;
    loop {
        n += 1;
        let mut s = want(index * 1_000_000 + n, "p", CPU, GIB);
        s.who = who("p", &format!("w{index}"), "");
        ledger.submit(&s, 1).unwrap();
        for a in ledger.admit(1).unwrap() {
            ledger.release(&a.reservation_id, 1).unwrap();
        }
    }
}

#[test]
fn worker_entry() {
    if let Ok(spec) = std::env::var(LOOPER) {
        let parts: Vec<&str> = spec.split('|').collect();
        looper_main(Path::new(parts[0]), parts[1].parse().unwrap());
    }
    let Ok(spec) = std::env::var(ROLE) else {
        return;
    };
    let parts: Vec<&str> = spec.split('|').collect();
    worker_main(
        Path::new(parts[0]),
        parts[1].parse().unwrap(),
        parts[2].parse().unwrap(),
        parts[3].parse().unwrap(),
    );
}

fn run_processes(slots: u32, mem: u64, bound: usize, processes: u128, jobs: u128) {
    let mut rig = rig();
    let mut p = probe("shared", 0);
    p.memory_bytes = 16 * GIB;
    rig.ledger
        .record_probe("shared", &ProbeResult::Reported(p), 0)
        .unwrap();
    rig.ledger
        .set_limits(
            "shared",
            &Limits {
                slots,
                headroom_nano_cpus: 0,
                headroom_memory_bytes: 0,
                max_probe_age: 60,
            },
            0,
        )
        .unwrap();
    let dir = rig.dir.path().to_path_buf();
    fs::create_dir(dir.join("witness")).unwrap();

    let mut children: Vec<_> = (1..=processes)
        .map(|index| {
            Command::new(std::env::current_exe().unwrap())
                .args(["--exact", "worker_entry", "--nocapture", "--test-threads=1"])
                .env(ROLE, format!("{}|{index}|{jobs}|{mem}", dir.display()))
                .spawn()
                .unwrap()
        })
        .collect();

    let started = Instant::now();
    while fs::read_dir(dir.join("witness")).unwrap().count() < bound {
        assert!(
            started.elapsed() < Duration::from_secs(120),
            "workers never filled the host"
        );
        sleep(Duration::from_millis(2));
    }
    sleep(Duration::from_millis(50));
    assert_eq!(rig.ledger.active().unwrap().len(), bound);
    assert_eq!(fs::read_dir(dir.join("witness")).unwrap().count(), bound);
    fs::write(dir.join("gate"), b"").unwrap();

    for child in &mut children {
        assert!(child.wait().unwrap().success());
    }

    let most_seen: usize = (1..=processes)
        .map(|i| {
            fs::read_to_string(dir.join(format!("seen-{i}")))
                .unwrap()
                .parse::<usize>()
                .unwrap()
        })
        .max()
        .unwrap();
    assert_eq!(
        most_seen, bound,
        "the independent witness saw exactly the bound"
    );

    let events = rig.ledger.events().unwrap();
    let caps = BTreeMap::from([("shared".to_owned(), (8 * CPU, 16 * GIB))]);
    assert_eq!(replay(&events, &caps), Vec::<String>::new());
    let admits = events.iter().filter(|e| e.kind == "ADMIT").count();
    let releases = events.iter().filter(|e| e.kind == "RELEASE").count();
    assert_eq!(admits as u128, processes * jobs);
    assert_eq!(releases, admits);
    assert!(rig.ledger.check().unwrap().is_empty());
    assert!(rig.ledger.active().unwrap().is_empty());
    assert_eq!(rig.ledger.hosts(1).unwrap()[0].slots_in_use, 0);
}

#[test]
fn four_processes_never_exceed_the_memory_that_allows_two_857() {
    run_processes(8, 6 * GIB, 2, 4, 12);
}

#[test]
fn four_processes_never_exceed_a_limit_of_three_slots_857() {
    run_processes(3, GIB, 3, 4, 12);
}

#[test]
fn two_processes_never_exceed_a_limit_of_one_slot_857() {
    run_processes(1, GIB, 1, 2, 20);
}

#[test]
fn a_client_killed_at_any_moment_leaves_a_consistent_ledger_857() {
    let mut rig = rig();
    host_ready(&mut rig, "shared", "shared", 2);
    let dir = rig.dir.path().to_path_buf();
    let caps = BTreeMap::from([("shared".to_owned(), (8 * CPU, 16 * GIB))]);
    let mut killed_with_a_reservation = 0;

    for round in 1..=12u128 {
        let before = rig.ledger.events().unwrap().len();
        let mut child = Command::new(std::env::current_exe().unwrap())
            .args(["--exact", "worker_entry", "--nocapture", "--test-threads=1"])
            .env(LOOPER, format!("{}|{round}", dir.display()))
            .spawn()
            .unwrap();
        let started = Instant::now();
        while rig.ledger.events().unwrap().len() < before + 7 * usize::try_from(round).unwrap() {
            assert!(
                started.elapsed() < Duration::from_secs(120),
                "the client never made progress"
            );
            sleep(Duration::from_millis(1));
        }
        child.kill().unwrap();
        child.wait().unwrap();

        assert_eq!(
            rig.ledger.check().unwrap(),
            Vec::<String>::new(),
            "round {round}"
        );
        assert_eq!(
            replay(&rig.ledger.events().unwrap(), &caps),
            Vec::<String>::new()
        );
        let held = rig.ledger.active().unwrap();
        assert!(held.len() <= 2);
        killed_with_a_reservation += usize::from(!held.is_empty());
        for a in held {
            rig.ledger.release(&a.reservation_id, 2).unwrap();
        }
        assert_eq!(rig.ledger.hosts(2).unwrap()[0].slots_in_use, 0);
    }
    println!("12 kills, {killed_with_a_reservation} of them with a reservation still held");

    rig.ledger.submit(&small(999, "p"), 3).unwrap();
    let next = rig.ledger.admit(3).unwrap();
    assert!(next.iter().any(|a| a.job_id == jid(999)));
    assert!(next.len() <= 2);
    assert!(rig.ledger.check().unwrap().is_empty());
}
