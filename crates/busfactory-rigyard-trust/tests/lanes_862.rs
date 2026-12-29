mod common;

use std::fs;
use std::path::Path;

use busfactory_rigyard_trust::lanes::Lanes;
use busfactory_rigyard_trust::stage::stage;
use busfactory_rigyard_trust::writeback::{apply, Change};
use busfactory_rigyard_trust::Refusal;
use common::*;

fn names(dir: &Path) -> Vec<String> {
    let mut found: Vec<String> = fs::read_dir(dir.join("src"))
        .map(|listing| {
            listing
                .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
                .collect()
        })
        .unwrap_or_default();
    found.sort();
    found
}

#[test]
fn l01_two_dirty_lanes_never_see_each_other() {
    let dir = tempfile::tempdir().unwrap();
    let lanes = Lanes::new(dir.path().join("lanes"), 40_000, 10, 8);
    let a = lanes.claim("busfactory", "lane-a").unwrap();
    let b = lanes.claim("busfactory", "lane-b").unwrap();
    let (wa, wb) = (dir.path().join("wt-a"), dir.path().join("wt-b"));
    for (tree, own, text) in [(&wa, "only_a.rs", "dirty-a"), (&wb, "only_b.rs", "dirty-b")] {
        write(tree, "src/lib.rs", text);
        write(tree, &format!("src/{own}"), text);
    }
    let policy = policy();
    let redactor = busfactory_rigyard_trust::redact::Redactor::default();
    let mut rig_a = SimRig::new(a.work.clone());
    let mut rig_b = SimRig::new(b.work.clone());
    rig_a.receive(&wa, &stage(&wa, &policy, &redactor).unwrap(), &a.env());
    rig_b.receive(&wb, &stage(&wb, &policy, &redactor).unwrap(), &b.env());

    record(
        "L01 lane A sees its own dirty files",
        names(&a.work) == ["lib.rs", "only_a.rs"],
    );
    record(
        "L02 lane B sees its own dirty files",
        names(&b.work) == ["lib.rs", "only_b.rs"],
    );
    record(
        "L03 same path, different content per lane",
        fs::read_to_string(a.work.join("src/lib.rs")).unwrap() == "dirty-a"
            && fs::read_to_string(b.work.join("src/lib.rs")).unwrap() == "dirty-b",
    );
    record(
        "L04 temp, data and work directories are all different",
        a.tmp != b.tmp && a.data != b.data && a.work != b.work,
    );
    record(
        "L05 port blocks do not overlap",
        a.ports.end <= b.ports.start || b.ports.end <= a.ports.start,
    );
    fs::write(a.tmp.join("scratch.db"), "lane a database").unwrap();
    fs::write(a.data.join("state.db"), "lane a state").unwrap();
    record(
        "L06 a file in A's temp and data is not in B's",
        fs::read_dir(&b.tmp).unwrap().count() == 0 && fs::read_dir(&b.data).unwrap().count() == 0,
    );
    let env_a = a.env();
    let env_b = b.env();
    record(
        "L07 the environment handed to each lane names its own directories and ports",
        env_a != env_b
            && env_a
                .iter()
                .any(|(k, v)| k == "TMPDIR" && v == &a.tmp.display().to_string()),
    );
    let a_mode = {
        use std::os::unix::fs::PermissionsExt;
        fs::metadata(a.work.parent().unwrap())
            .unwrap()
            .permissions()
            .mode()
            & 0o777
    };
    record(
        "L08 a lane directory is private to its owner",
        a_mode == 0o700,
    );
}

#[test]
fn l10_lane_claims_are_exclusive_and_ports_never_collide_under_concurrency() {
    let dir = tempfile::tempdir().unwrap();
    let lanes = Lanes::new(dir.path().join("lanes"), 40_000, 10, 16);
    let first = lanes.claim("busfactory", "lane-0").unwrap();
    record(
        "L10 a live lane cannot be claimed twice",
        lanes.claim("busfactory", "lane-0").err() == Some(Refusal::LaneBusy("lane-0".into())),
    );
    lanes.release(&first);
    record(
        "L11 a released lane can be claimed again",
        lanes.claim("busfactory", "lane-0").is_ok(),
    );
    lanes.release(&first);

    let claimed: Vec<_> = std::thread::scope(|scope| {
        let handles: Vec<_> = (0..16)
            .map(|n| {
                let lanes = &lanes;
                scope.spawn(move || lanes.claim("busfactory", &format!("c-{n}")).unwrap())
            })
            .collect();
        handles.into_iter().map(|h| h.join().unwrap()).collect()
    });
    let mut disjoint = true;
    for (i, x) in claimed.iter().enumerate() {
        for y in &claimed[i + 1..] {
            disjoint &= x.ports.end <= y.ports.start || y.ports.end <= x.ports.start;
        }
    }
    record(
        "L12 sixteen concurrent claims get sixteen disjoint port blocks",
        disjoint && claimed.len() == 16,
    );
    record(
        "L13 the seventeenth is refused",
        lanes.claim("busfactory", "c-extra").err() == Some(Refusal::PortsExhausted),
    );
    for bad in ["", ".", "..", "a/b", "../x"] {
        record(
            &format!("L14 lane name {bad:?} is refused"),
            matches!(lanes.claim("busfactory", bad), Err(Refusal::BadPath(_))),
        );
    }
}

fn base() -> (World, busfactory_rigyard_trust::gate::Sent) {
    let mut world = World::new();
    let sent = world.submit().unwrap();
    (world, sent)
}

fn run(
    world: &World,
    sent: &busfactory_rigyard_trust::gate::Sent,
    changes: &[Change],
) -> busfactory_rigyard_trust::Result<busfactory_rigyard_trust::writeback::Applied> {
    apply(
        &world.root,
        &sent.staged,
        changes,
        &world.dir.path().join("preserve"),
        &world.gate.policy,
        &world.gate.redactor,
    )
}

fn put(path: &str, text: &str) -> Change {
    Change::Write {
        path: path.into(),
        bytes: text.as_bytes().to_vec(),
        executable: false,
    }
}

#[test]
fn l20_a_second_write_to_the_same_path_is_refused_and_both_versions_are_kept() {
    let (world, sent) = base();
    let first = run(&world, &sent, &[put("src/lib.rs", "from job one")]).unwrap();
    record(
        "L20 the first write-back is applied",
        first.written == ["src/lib.rs"],
    );

    let refusal = run(
        &world,
        &sent,
        &[
            put("src/new_b.rs", "only in two"),
            put("src/lib.rs", "from job two"),
        ],
    )
    .err()
    .expect("refused");
    let Refusal::Conflict { paths, preserved } = refusal else {
        panic!("not a conflict");
    };
    record("L21 the conflicting path is named", paths == ["src/lib.rs"]);
    record(
        "L22 the working file keeps the first version",
        fs::read_to_string(world.root.join("src/lib.rs")).unwrap() == "from job one",
    );
    record(
        "L23 the local version is preserved",
        fs::read_to_string(preserved.join("src/lib.rs.local")).unwrap() == "from job one",
    );
    record(
        "L24 the remote version is preserved",
        fs::read_to_string(preserved.join("src/lib.rs.remote")).unwrap() == "from job two",
    );
    record(
        "L25 the rest of the refused batch is not applied",
        !world.root.join("src/new_b.rs").exists(),
    );
    record(
        "L27 the whole remote batch is kept so one conflict costs no re-run",
        fs::read_to_string(preserved.join("src/new_b.rs.remote")).unwrap() == "only in two",
    );
    let leftovers = fs::read_dir(world.root.join("src"))
        .unwrap()
        .filter(|e| {
            e.as_ref()
                .unwrap()
                .file_name()
                .to_string_lossy()
                .contains(".rigyard-")
        })
        .count();
    record("L26 no temporary file is left behind", leftovers == 0);
}

#[test]
fn l30_a_local_edit_made_while_the_job_ran_is_never_overwritten() {
    let (world, sent) = base();
    fs::write(
        world.root.join("src/lib.rs"),
        "edited by the developer meanwhile",
    )
    .unwrap();
    let refusal = run(&world, &sent, &[put("src/lib.rs", "from the rig")])
        .err()
        .expect("refused");
    record(
        "L30 refused as a conflict",
        matches!(refusal, Refusal::Conflict { ref paths, .. } if paths == &["src/lib.rs"]),
    );
    record(
        "L31 the developer's edit stands",
        fs::read_to_string(world.root.join("src/lib.rs")).unwrap()
            == "edited by the developer meanwhile",
    );

    let (world, sent) = base();
    fs::write(
        world.root.join("src/lib.rs"),
        "edited by the developer meanwhile",
    )
    .unwrap();
    let refusal = run(
        &world,
        &sent,
        &[Change::Delete {
            path: "src/lib.rs".into(),
        }],
    )
    .err()
    .expect("refused");
    record(
        "L32 a remote delete of a locally edited file is refused",
        matches!(refusal, Refusal::Conflict { .. }),
    );

    let (world, sent) = base();
    write(
        &world.root,
        "src/never_synced.rs",
        "exists locally, was never sent",
    );
    let refusal = run(&world, &sent, &[put("src/never_synced.rs", "from the rig")])
        .err()
        .expect("refused");
    record(
        "L33 a file that exists locally but was never synced is not overwritten",
        matches!(refusal, Refusal::Conflict { .. }),
    );
}

#[test]
fn l40_unconflicted_changes_apply_in_full_and_convergent_writes_are_not_conflicts() {
    let (world, sent) = base();
    let bytes = Change::Write {
        path: "src/tool.sh".into(),
        bytes: b"#!/bin/sh\n".to_vec(),
        executable: true,
    };
    let applied = run(
        &world,
        &sent,
        &[
            put("src/lib.rs", "new"),
            bytes,
            put("src/deep/er/file.rs", "deep"),
            Change::Delete {
                path: "tests/it.rs".into(),
            },
            Change::Link {
                path: "src/alias".into(),
                target: "lib.rs".into(),
            },
            put("target/debug/out", "never pulled"),
        ],
    )
    .unwrap();
    record(
        "L40 writes, a delete and a link are applied",
        applied.written == ["src/lib.rs", "src/tool.sh", "src/deep/er/file.rs"]
            && applied.deleted == ["tests/it.rs"]
            && applied.linked == ["src/alias"],
    );
    record(
        "L41 a path outside the allow-list is skipped and reported",
        applied.skipped == ["target/debug/out"] && !world.root.join("target").exists(),
    );
    use std::os::unix::fs::PermissionsExt;
    record(
        "L42 the executable bit follows",
        fs::metadata(world.root.join("src/tool.sh"))
            .unwrap()
            .permissions()
            .mode()
            & 0o111
            != 0,
    );
    record(
        "L43 the link exists and points inside",
        fs::read_link(world.root.join("src/alias")).unwrap() == Path::new("lib.rs"),
    );

    let again = run(&world, &sent, &[put("src/lib.rs", "new")]).unwrap();
    record(
        "L44 writing what is already there is not a conflict",
        again.written == ["src/lib.rs"],
    );
}

#[test]
fn l50_two_write_backs_at_once_do_not_interleave() {
    let (world, sent) = base();
    let held = fs::File::open(&world.root).unwrap();
    held.lock().unwrap();
    let refusal = run(&world, &sent, &[put("src/lib.rs", "blocked")]).err();
    record(
        "L50 a write-back is refused while another holds the workspace",
        refusal == Some(Refusal::WriteBackBusy),
    );
    let elsewhere = apply(
        &world.root,
        &sent.staged,
        &[put("src/lib.rs", "blocked")],
        &world.dir.path().join("another-preserve"),
        &world.gate.policy,
        &world.gate.redactor,
    )
    .err();
    record(
        "L52 a different preserve directory does not get around the lock",
        elsewhere == Some(Refusal::WriteBackBusy),
    );
    held.unlock().unwrap();
    record(
        "L51 and goes through once it is released",
        run(&world, &sent, &[put("src/lib.rs", "now")]).is_ok(),
    );
}

#[test]
fn l60_the_default_deny_policy_lets_no_write_back_land() {
    let (mut world, sent) = base();
    world.gate.policy = busfactory_rigyard_trust::policy::Policy::default();
    let applied = run(&world, &sent, &[put("src/lib.rs", "x")]).unwrap();
    record(
        "L60 nothing is written under the default policy",
        applied.written.is_empty() && applied.skipped == ["src/lib.rs"],
    );
}

#[test]
fn l70_a_job_cannot_run_in_a_lane_claimed_for_another_project() {
    let mut world = World::new();
    let lanes = Lanes::new(world.dir.path().join("lanes"), 40_000, 10, 4);
    let mine = lanes.claim("busfactory", "lane-a").unwrap();
    let theirs = lanes.claim("other-project", "lane-b").unwrap();
    let mut job = job("alice", "key-lane", 90);
    job.wave = Some("wave-1".into());
    job.lane = Some("lane-a".into());
    let root = world.root.clone();
    let alice = world.alice.clone();
    let wrong_project = world
        .gate
        .submit(
            ALICE,
            &alice,
            job.clone(),
            &root,
            &client_env(),
            Some(&theirs),
            NOW,
        )
        .err();
    record(
        "L70 a lane of another project is refused",
        wrong_project == Some(Refusal::NotCovered("lane")),
    );
    let right = world
        .gate
        .submit(ALICE, &alice, job, &root, &client_env(), Some(&mine), NOW);
    record(
        "L71 the lane of the job's own project is accepted",
        right.is_ok(),
    );
}
