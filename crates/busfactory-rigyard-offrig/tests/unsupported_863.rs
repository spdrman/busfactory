mod lab863;

use std::os::unix::fs::symlink;

use busfactory_rigyard_journal::schema::{EnvEntry, OutcomeClass};
use busfactory_rigyard_offrig::dispatch::{Error, Unsupported};
use busfactory_rigyard_offrig::lifecycle::State;
use lab863::*;

fn lab() -> Lab {
    Lab::new(
        &[
            ("rig-a", Mode::Far, "m1"),
            ("rig-b", Mode::Far, "m2"),
            ("rig-u", Mode::Unlisted, "m3"),
        ],
        2,
    )
}

fn env(name: &str, value: Option<&str>, redacted: bool) -> EnvEntry {
    EnvEntry {
        name: name.into(),
        value: value.map(String::from),
        redacted,
    }
}

fn expect_refused(
    lab: &mut Lab,
    job_n: u128,
    job: busfactory_rigyard_journal::schema::Job,
    wanted: Unsupported,
) {
    let admitted = lab.admit(&job);
    let first = uid(job_n * 10);
    match lab.dispatch(&admitted, first) {
        Err(Error::Unsupported(reason)) => assert_eq!(reason, wanted, "job {job_n}"),
        Err(other) => panic!("job {job_n}: {other}"),
        Ok(dispatched) => panic!("job {job_n} was dispatched, {:?}", dispatched.state),
    }
    assert!(
        lab.invocations().is_empty(),
        "job {job_n} reached the client"
    );
    assert!(lab.effects().is_empty());
    let receipts = lab.receipts(first);
    assert_eq!(receipts.len(), 1, "job {job_n}");
    assert_eq!(receipts[0].outcome.class, OutcomeClass::Rejected);
    let message = receipts[0].outcome.message.clone().unwrap();
    assert!(
        message.contains(wanted.name()) && message.contains(wanted.reason()),
        "job {job_n}: {message}"
    );
    assert_eq!(
        lab.adapter.store.status(first).unwrap().state,
        State::Finished
    );
    assert!(!lab.adapter.store.holds_reservation(first).unwrap());
    assert!(lab
        .adapter
        .release_when_clear(&mut lab.ledger, first, 2)
        .unwrap());

    let again = lab.queue(&job, 2);
    let busfactory_rigyard_admission::model::Status::Admitted(second) = again else {
        panic!("{again:?}");
    };
    match lab.dispatch(&second, uid(job_n * 10 + 1)) {
        Err(Error::Unsupported(reason)) => assert_eq!(reason, wanted, "a retry of job {job_n}"),
        Err(other) => panic!("{other}"),
        Ok(_) => panic!("a retry of job {job_n} was dispatched"),
    }
    assert!(lab.invocations().is_empty());
    assert!(lab
        .adapter
        .release_when_clear(&mut lab.ledger, uid(job_n * 10 + 1), 3)
        .unwrap());
}

#[test]
fn a_rig_that_is_not_in_the_adapter_config_is_refused_863() {
    let mut lab = lab();
    let job = lab.job(40, "rig-u", &["ok", "T"]);
    expect_refused(&mut lab, 40, job, Unsupported::RigUnknown);
}

#[test]
fn a_rig_whose_flag_is_off_is_refused_863() {
    let mut lab = lab();
    lab.adapter.rigs[0].enabled = false;
    let job = lab.job(41, "rig-a", &["ok", "T"]);
    expect_refused(&mut lab, 41, job, Unsupported::RigDisabled);
}

#[test]
fn a_hosted_rig_is_refused_863() {
    let mut lab = lab();
    lab.adapter.rigs[0].hosted = true;
    let job = lab.job(42, "rig-a", &["ok", "T"]);
    expect_refused(&mut lab, 42, job, Unsupported::RigHosted);
}

#[test]
fn a_rig_on_another_host_than_the_one_reserved_is_refused_863() {
    let mut lab = lab();
    let mut job = lab.job(43, "rig-a", &["ok", "T"]);
    job.placement.pinned_target = Some("rig-b".into());
    expect_refused(&mut lab, 43, job, Unsupported::RigNotReserved);
}

#[test]
fn a_reservation_that_was_released_is_refused_863() {
    let mut lab = lab();
    let job = lab.job(44, "rig-a", &["ok", "T"]);
    let admitted = lab.admit(&job);
    lab.ledger.release(&admitted.reservation_id, 2).unwrap();
    match lab.dispatch(&admitted, uid(440)) {
        Err(Error::Unsupported(Unsupported::ReservationMissing)) => {}
        other => panic!("{:?}", other.map(|d| d.state)),
    }
    assert!(lab.invocations().is_empty());
}

#[test]
fn a_reservation_that_was_edited_is_refused_863() {
    let mut lab = lab();
    let job = lab.job(45, "rig-a", &["ok", "T"]);
    let mut admitted = lab.admit(&job);
    admitted.host_id = "m2".into();
    match lab.dispatch(&admitted, uid(450)) {
        Err(Error::Unsupported(Unsupported::ReservationMissing)) => {}
        other => panic!("{:?}", other.map(|d| d.state)),
    }
    assert!(lab.invocations().is_empty());
}

#[test]
fn a_job_that_allows_fallback_is_refused_863() {
    let mut lab = lab();
    let mut job = lab.job(46, "rig-a", &["ok", "T"]);
    job.placement.allow_fallback = true;
    expect_refused(&mut lab, 46, job, Unsupported::FallbackAllowed);
}

#[test]
fn a_job_that_did_not_pass_the_trust_gate_is_refused_863() {
    let mut lab = lab();
    let mut no_project = lab.job(47, "rig-a", &["ok", "T"]);
    no_project.trust.project_trust_digest = None;
    expect_refused(&mut lab, 47, no_project, Unsupported::NotTrusted);
    let mut no_rig = lab.job(48, "rig-a", &["ok", "T"]);
    no_rig.trust.rig = None;
    expect_refused(&mut lab, 48, no_rig, Unsupported::NotTrusted);
}

#[test]
fn a_job_that_needs_a_tty_is_refused_863() {
    let mut lab = lab();
    let mut job = lab.job(49, "rig-a", &["ok", "T"]);
    job.placement.requires = vec!["tty".into()];
    expect_refused(&mut lab, 49, job, Unsupported::TtyRequired);
}

#[test]
fn a_job_that_needs_a_port_forward_is_refused_863() {
    let mut lab = lab();
    let mut forward = lab.job(50, "rig-a", &["ok", "T"]);
    forward.placement.requires = vec!["port:8080".into()];
    expect_refused(&mut lab, 50, forward, Unsupported::PortForward);
    let mut reverse = lab.job(51, "rig-a", &["ok", "T"]);
    reverse.placement.requires = vec!["forward:3000".into()];
    expect_refused(&mut lab, 51, reverse, Unsupported::PortForward);
}

#[test]
fn a_job_that_needs_a_snapshot_or_a_hosted_provider_is_refused_863() {
    let mut lab = lab();
    let mut snapshot = lab.job(52, "rig-a", &["ok", "T"]);
    snapshot.placement.requires = vec!["snapshot".into()];
    expect_refused(&mut lab, 52, snapshot, Unsupported::Snapshot);
    let mut hosted = lab.job(53, "rig-a", &["ok", "T"]);
    hosted.placement.requires = vec!["provider:hosted".into()];
    expect_refused(&mut lab, 53, hosted, Unsupported::RigHosted);
}

#[test]
fn an_environment_entry_the_trust_policy_denies_is_refused_863() {
    let mut lab = lab();
    let cases = [
        env("DEPLOY_TOKEN", Some("value-one-0001"), false),
        env("NOTE", None, true),
        env(
            "NOTE",
            Some("ghp_RY11SHAPECANARY0000000000000000000001"),
            false,
        ),
    ];
    for (at, entry) in cases.into_iter().enumerate() {
        let mut job = lab.job(60 + at as u128, "rig-a", &["ok", "T"]);
        job.env = vec![entry];
        expect_refused(&mut lab, 60 + at as u128, job, Unsupported::SecretEnv);
    }
}

#[test]
fn a_known_secret_value_in_the_environment_is_refused_863() {
    let mut lab = lab();
    lab.redactor.learn(["ry11-learned-secret-0001"]);
    let mut job = lab.job(65, "rig-a", &["ok", "T"]);
    job.env = vec![env("NOTE", Some("ry11-learned-secret-0001"), false)];
    expect_refused(&mut lab, 65, job, Unsupported::SecretEnv);
}

#[test]
fn a_secret_in_the_command_line_is_refused_863() {
    let mut lab = lab();
    let job = lab.job(
        66,
        "rig-a",
        &["ok", "ghp_RY11ARGVCANARY0000000000000000000001"],
    );
    expect_refused(&mut lab, 66, job, Unsupported::SecretCommand);
}

#[test]
fn an_environment_name_the_adapter_owns_is_refused_863() {
    let mut lab = lab();
    let names = [
        "RIGYARD_ATTEMPT_ID",
        "OFFRIG_RIG",
        "DO_NOT_TRACK",
        "A=B",
        "",
    ];
    for (at, name) in names.into_iter().enumerate() {
        let mut job = lab.job(70 + at as u128, "rig-a", &["ok", "T"]);
        job.env = vec![env(name, Some("x"), false)];
        expect_refused(&mut lab, 70 + at as u128, job, Unsupported::ReservedEnv);
    }
}

#[test]
fn a_working_directory_outside_the_workspace_is_refused_863() {
    let mut lab = lab();
    let outside = tempfile::tempdir().unwrap();
    symlink(outside.path(), lab.root.join("link")).unwrap();
    std::fs::create_dir_all(lab.root.join("sub")).unwrap();
    for (at, cwd) in ["../x", "/etc", "", "sub/../../x", "link", "missing"]
        .into_iter()
        .enumerate()
    {
        let mut job = lab.job(80 + at as u128, "rig-a", &["ok", "T"]);
        job.command.cwd = cwd.into();
        expect_refused(&mut lab, 80 + at as u128, job, Unsupported::CwdEscapes);
    }
}

#[test]
fn a_working_directory_inside_the_workspace_is_the_client_directory_863() {
    let mut lab = lab();
    std::fs::create_dir_all(lab.root.join("sub")).unwrap();
    let mut job = lab.job(91, "rig-a", &["ok", "TOKEN-SUB"]);
    job.command.cwd = "sub".into();
    let admitted = lab.admit(&job);
    assert_eq!(lab.run(&admitted, uid(910)), 0);
    let stage = std::fs::canonicalize(
        lab.dir
            .join("work")
            .join(uid(910).to_string())
            .join("stage"),
    )
    .unwrap();
    assert_eq!(
        lab.runs()[0]["cwd"],
        stage.join("sub").to_string_lossy().as_ref()
    );
}

#[test]
fn a_job_the_ledger_placed_on_another_host_is_not_sent_to_the_rig_it_named_863() {
    let mut lab = Lab::new(&[("rig-a", Mode::Far, "m1"), ("rig-b", Mode::Far, "m2")], 1);
    let blocker = lab.job(95, "rig-a", &["ok", "T"]);
    let held = lab.admit(&blocker);
    let mut floating = lab.job(96, "rig-a", &["ok", "T"]);
    floating.placement.pinned_target = None;
    let admitted = lab.admit(&floating);
    assert_ne!(admitted.host_id, held.host_id);
    match lab.dispatch(&admitted, uid(960)) {
        Err(Error::Unsupported(Unsupported::RigNotReserved)) => {}
        other => panic!("{:?}", other.map(|d| d.state)),
    }
    assert!(lab.invocations().is_empty());
    assert!(lab.effects().is_empty());
}

#[test]
fn a_job_pinned_to_another_alias_on_the_reserved_host_is_refused_863() {
    let mut lab = Lab::new(&[("rig-a", Mode::Far, "m1"), ("rig-b", Mode::Far, "m1")], 2);
    let mut job = lab.job(97, "rig-a", &["ok", "T"]);
    job.placement.pinned_target = Some("rig-b".into());
    let admitted = lab.admit(&job);
    match lab.dispatch(&admitted, uid(970)) {
        Err(Error::Unsupported(Unsupported::RigNotReserved)) => {}
        other => panic!("{:?}", other.map(|d| d.state)),
    }
    assert!(lab.invocations().is_empty());
    assert!(lab.effects().is_empty());
}
