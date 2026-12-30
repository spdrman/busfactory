mod lab863;

use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::path::Path;
use std::process::Command;
use std::time::UNIX_EPOCH;

use busfactory_rigyard_journal::schema::{JobPhase, OutcomeClass};
use lab863::*;
use uuid::Uuid;

fn footer_of(lab: &mut Lab) -> (String, Uuid) {
    lab.adapter.verify_outputs = true;
    let job = lab.job(71, "rig-a", &["ok", "TOKEN-FOOT", "50"]);
    let admitted = lab.admit(&job);
    let attempt = uid(7101);
    assert_eq!(lab.run(&admitted, attempt), 0);
    let argv = strings(&lab.runs()[0]["argv"]);
    let command = after_separator(&argv);
    assert_eq!(command[..2], ["sh", "-c"]);
    assert_eq!(command[3], "rigyard-run");
    assert_eq!(command[4..], ["ok", "TOKEN-FOOT", "50"]);
    (command[2].clone(), attempt)
}

fn run_footer(script: &str, dir: &Path, stubs: &Path) -> std::process::Output {
    Command::new("sh")
        .args(["-c", script, "rigyard-run", "true"])
        .current_dir(dir)
        .env_clear()
        .env("PATH", format!("{}:/usr/bin:/bin", stubs.display()))
        .output()
        .unwrap()
}

#[test]
fn the_footer_never_creates_a_file_that_was_deleted_after_it_was_found_917() {
    let mut lab = Lab::new(&[("rig-a", Mode::Far, "m1")], 8);
    let (script, _) = footer_of(&mut lab);
    let work = tempfile::tempdir().unwrap();
    let stubs = tempfile::tempdir().unwrap();
    fs::write(work.path().join("gone.txt"), "x").unwrap();
    fs::write(work.path().join("keep.txt"), "y").unwrap();
    let stub = stubs.path().join("touch");
    fs::write(
        &stub,
        "#!/bin/sh\nrm -f gone.txt\nexec /usr/bin/touch \"$@\"\n",
    )
    .unwrap();
    fs::set_permissions(&stub, fs::Permissions::from_mode(0o755)).unwrap();
    let out = run_footer(&script, work.path(), stubs.path());
    assert!(out.status.success(), "{out:?}");
    assert!(!work.path().join("gone.txt").exists());
    let kept = fs::metadata(work.path().join("keep.txt"))
        .unwrap()
        .modified()
        .unwrap()
        .duration_since(UNIX_EPOCH)
        .unwrap()
        .as_secs();
    assert!(kept > 2_000_000_000, "{kept}");
}

#[test]
fn the_listing_is_named_after_the_attempt_so_no_user_file_can_be_it_917() {
    let mut lab = Lab::new(&[("rig-a", Mode::Far, "m1")], 8);
    let (script, attempt) = footer_of(&mut lab);
    let work = tempfile::tempdir().unwrap();
    let stubs = tempfile::tempdir().unwrap();
    fs::write(work.path().join("keep.txt"), "y").unwrap();
    fs::write(work.path().join(".rigyard-outputs.sha256"), "mine\n").unwrap();
    let out = run_footer(&script, work.path(), stubs.path());
    assert!(out.status.success(), "{out:?}");
    assert_eq!(
        fs::read_to_string(work.path().join(".rigyard-outputs.sha256")).unwrap(),
        "mine\n"
    );
    let listing = work
        .path()
        .join(format!(".rigyard-outputs-{attempt}.sha256"));
    let listed = fs::read_to_string(&listing).unwrap();
    assert!(listed.contains("./keep.txt"), "{listed}");
    assert!(
        !listed.contains(&format!(".rigyard-outputs-{attempt}")),
        "{listed}"
    );
}

#[test]
fn a_write_back_the_trust_gate_refuses_leaves_the_job_held_917() {
    let mut lab = Lab::new(&[("rig-a", Mode::Far, "m1")], 8);
    let job = lab.job(72, "rig-a", &["plant", "TOKEN-HOLD", "50", ".env", "X=1\n"]);
    let admitted = lab.admit(&job);
    let attempt = uid(7201);
    assert_eq!(lab.run(&admitted, attempt), 0);
    assert!(lab
        .adapter
        .write_back(&lab.redactor, attempt, &lab.root)
        .is_err());
    let status = lab.adapter.store.journal.status(job.job_id).unwrap();
    assert_eq!(status.phase, JobPhase::Held);
    assert_eq!(status.last_class, Some(OutcomeClass::Unknown));
}
