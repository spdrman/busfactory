use std::collections::BTreeSet;
use std::fs;
use std::path::PathBuf;

use busfactory_rigyard_admission::model::{Constraint, Reason};
use uuid::Uuid;

fn reasons() -> Vec<Reason> {
    vec![
        Reason::NeverProbed {
            alias: String::new(),
        },
        Reason::NoHost,
        Reason::ProbeStale { age: 0, max: 0 },
        Reason::ProbeFailed {
            tick: 0,
            error: String::new(),
        },
        Reason::Paused,
        Reason::SlotsFull {
            in_use: 0,
            limit: 0,
        },
        Reason::SlotsOverLimit {
            in_use: 0,
            limit: 0,
        },
        Reason::CpuBusy { need: 0, free: 0 },
        Reason::MemoryBusy { need: 0, free: 0 },
        Reason::GpusBusy { need: 0, free: 0 },
        Reason::DeviceBusy {
            name: String::new(),
            holder: String::new(),
        },
        Reason::HeldForAged {
            job: Uuid::nil(),
            age: 0,
        },
    ]
}

fn constraints() -> Vec<Constraint> {
    vec![
        Constraint::Slots { need: 0, limit: 0 },
        Constraint::Cpu {
            need: 0,
            allowed: 0,
        },
        Constraint::Memory {
            need: 0,
            allowed: 0,
        },
        Constraint::Gpus { need: 0, have: 0 },
        Constraint::Device {
            name: String::new(),
        },
        Constraint::Label {
            name: String::new(),
        },
    ]
}

fn every_reason_is_listed(r: &Reason) {
    match r {
        Reason::NeverProbed { .. }
        | Reason::NoHost
        | Reason::ProbeStale { .. }
        | Reason::ProbeFailed { .. }
        | Reason::Paused
        | Reason::SlotsFull { .. }
        | Reason::SlotsOverLimit { .. }
        | Reason::CpuBusy { .. }
        | Reason::MemoryBusy { .. }
        | Reason::GpusBusy { .. }
        | Reason::DeviceBusy { .. }
        | Reason::HeldForAged { .. } => {}
    }
}

fn every_constraint_is_listed(c: &Constraint) {
    match c {
        Constraint::Slots { .. }
        | Constraint::Cpu { .. }
        | Constraint::Memory { .. }
        | Constraint::Gpus { .. }
        | Constraint::Device { .. }
        | Constraint::Label { .. } => {}
    }
}

#[test]
fn the_reason_table_lists_every_wait_and_refusal_with_a_test_that_produces_it_857() {
    let root = PathBuf::from(env!("CARGO_MANIFEST_DIR"));
    let csv = fs::read_to_string(root.join("../../docs/rigyard/ry-05/reasons.csv")).unwrap();
    let rows: Vec<Vec<&str>> = csv
        .lines()
        .skip(1)
        .map(|l| l.splitn(5, ',').collect())
        .collect();
    reasons().iter().for_each(every_reason_is_listed);
    constraints().iter().for_each(every_constraint_is_listed);

    let expected: BTreeSet<&str> = reasons()
        .iter()
        .map(Reason::code)
        .chain(constraints().iter().map(Constraint::code))
        .collect();
    let listed: BTreeSet<&str> = rows.iter().map(|r| r[1]).collect();
    assert_eq!(listed, expected);
    assert_eq!(rows.len(), expected.len(), "one row per code");

    for row in &rows {
        assert_eq!(row.len(), 5, "{row:?}");
        let source = fs::read_to_string(root.join("tests").join(row[3])).unwrap();
        assert!(
            source.contains(&format!("fn {}()", row[4])),
            "{} has no test {} in {}",
            row[1],
            row[4],
            row[3]
        );
        assert!(row[4].ends_with("_857"));
    }
}
