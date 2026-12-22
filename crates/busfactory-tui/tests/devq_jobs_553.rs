mod common;

use std::sync::Arc;
use std::time::Duration;

use busfactory_core::*;
use busfactory_devq_core::client::DevqClient;
use busfactory_devq_core::config::{DevqConfig, JobSpec};
use busfactory_devq_core::fake_client::FakeClient;
use busfactory_devq_core::{AttemptId, DevqError, ErrorCode, JobId, JobState, JobStatus};
use busfactory_tui::devq::{spawn, Update};
use busfactory_tui::devq_jobs::Entry;
use busfactory_tui::Theme;
use common::*;
use crossterm::event::KeyCode as K;

const T0: u64 = 1_000_000_000;

fn entry(n: u32, origin: &str, profile: &str, argv: &[&str]) -> Entry {
    Entry {
        job: format!("019a000000007000800000000000{n:04}")
            .parse::<JobId>()
            .unwrap(),
        attempt: format!("019b000000007000800000000000{n:04}")
            .parse::<AttemptId>()
            .unwrap(),
        origin: origin.into(),
        profile: profile.into(),
        argv: argv.iter().map(|a| (*a).to_owned()).collect(),
        workspace: "/work/busfactory".into(),
    }
}

fn status_of(e: &Entry, state: JobState, reason: Option<&str>) -> JobStatus {
    let client = FakeClient::default();
    let request = DevqConfig::default()
        .request(JobSpec {
            argv: e.argv.clone(),
            cpu: Some("2".into()),
            memory: Some("4GiB".into()),
            ..JobSpec::default()
        })
        .unwrap();
    let mut status = submitted_status(&client, request);
    status.id = e.job;
    status.attempt.id = e.attempt;
    status.state = state;
    status.attempt.state = state;
    status.reason = reason.map(str::to_owned);
    status
}

fn submitted_status(client: &FakeClient, request: busfactory_devq_core::JobRequest) -> JobStatus {
    let rt = tokio::runtime::Builder::new_current_thread()
        .build()
        .unwrap();
    rt.block_on(async {
        let id = client.submit(&request).await.unwrap().job_id;
        client.status(id).await.unwrap()
    })
}

fn open(size: (u16, u16)) -> Rig {
    let mut r = Rig::new(session(), size, Theme::recording());
    r.type_text("/devq");
    r.key(K::Enter);
    r.ui.devq.tick(T0 - 120_000);
    r
}

fn register(r: &mut Rig, e: Entry, state: JobState, reason: Option<&str>, at: u64) {
    r.ui.devq.tick(at);
    r.ui.devq.apply(Update::Registered(e.clone()));
    r.ui.devq.apply(Update::Followed(
        e.job,
        Ok(Box::new(status_of(&e, state, reason))),
    ));
    r.settle();
}

fn three(r: &mut Rig) {
    register(
        r,
        entry(
            1,
            "claude-code",
            "unit-test",
            &["cargo", "test", "-p", "busfactory-tui"],
        ),
        JobState::Queued,
        None,
        T0 - 90_000,
    );
    register(
        r,
        entry(
            2,
            "ci-shell",
            "release-build",
            &["cargo", "build", "--release"],
        ),
        JobState::Running,
        None,
        T0 - 600_000 + 570_000,
    );
    register(
        r,
        entry(3, "claude-code", "lint", &["cargo", "clippy"]),
        JobState::Failed,
        Some("exit status 101"),
        T0 - 30_000,
    );
    r.ui.devq.tick(T0);
    r.settle();
}

fn snapshot(r: &Rig, name: &str) {
    let dir = concat!(env!("CARGO_MANIFEST_DIR"), "/tests/snapshots");
    busfactory_testkit::tui::check_snapshot(dir, name, ".txt", &r.text());
}

#[test]
fn a_list_with_one_queued_one_running_and_one_failed_job() {
    let mut r = open((110, 32));
    three(&mut r);
    snapshot(&r, "devq_553_three");
}

#[test]
fn each_row_shows_id_origin_profile_command_state_and_time_in_state() {
    let mut r = open((110, 32));
    three(&mut r);
    let text = r.text();
    for want in [
        "00000001",
        "claude-code",
        "unit-test",
        "cargo test -p busfactory-tui",
        "queued",
        "1m",
        "00000002",
        "ci-shell",
        "release-build",
        "running",
        "00000003",
        "lint",
        "failed",
        "30s",
    ] {
        assert!(text.contains(want), "missing {want:?} in\n{text}");
    }
}

#[test]
fn a_row_moves_from_queued_to_running_to_done_on_screen() {
    let mut r = open((110, 32));
    let e = entry(7, "claude-code", "unit-test", &["cargo", "test"]);
    register(&mut r, e.clone(), JobState::Queued, None, T0 - 60_000);
    assert!(r.text().contains("queued"));
    for (state, at) in [
        (JobState::Running, T0 - 30_000),
        (JobState::Succeeded, T0 - 5_000),
    ] {
        r.ui.devq.tick(at);
        r.ui.devq.apply(Update::Followed(
            e.job,
            Ok(Box::new(status_of(&e, state, None))),
        ));
        r.settle();
        assert!(r.text().contains(state.as_str()), "{}", r.text());
        assert_eq!(r.text().matches("00000007").count(), 1);
    }
    assert!(!r.text().contains("queued"));
}

#[test]
fn a_repeated_register_for_the_same_job_is_one_row() {
    let mut r = open((110, 32));
    let e = entry(4, "claude-code", "unit-test", &["cargo", "test"]);
    register(&mut r, e.clone(), JobState::Running, None, T0 - 10_000);
    r.ui.devq.apply(Update::Registered(e));
    r.settle();
    assert_eq!(r.text().matches("00000004").count(), 1, "{}", r.text());
}

#[test]
fn an_ended_job_keeps_its_row_until_it_is_cleared() {
    let mut r = open((110, 32));
    three(&mut r);
    r.ui.devq.tick(T0 + 3_600_000);
    r.settle();
    assert!(r.text().contains("00000003"));
    r.ui.devq.key(busfactory_core::KeyEvent {
        code: KeyCode::Char('c'),
        ctrl: false,
        alt: false,
        shift: false,
    });
    r.settle();
    let text = r.text();
    assert!(!text.contains("00000003"), "{text}");
    assert!(
        text.contains("00000001") && text.contains("00000002"),
        "{text}"
    );
}

#[test]
fn a_lost_coordinator_is_said_on_the_row_and_the_state_stays() {
    let mut r = open((110, 32));
    let e = entry(5, "claude-code", "unit-test", &["cargo", "test"]);
    register(&mut r, e.clone(), JobState::Running, None, T0 - 10_000);
    r.ui.devq.apply(Update::Followed(
        e.job,
        Err(DevqError::new(
            ErrorCode::CoordinatorUnavailable,
            "pool unreachable",
        )),
    ));
    r.settle();
    let text = r.text();
    assert!(
        text.contains("running") && text.contains("pool unreachable"),
        "{text}"
    );
}

async fn next_state(link: &mut busfactory_tui::devq::Link) -> JobState {
    let fut = async {
        loop {
            match link.updates.recv().await {
                Some(Update::Followed(_, Ok(s))) => return s.state,
                Some(_) => continue,
                None => panic!("the follower stopped"),
            }
        }
    };
    tokio::time::timeout(Duration::from_secs(10), fut)
        .await
        .unwrap()
}

#[test]
fn a_registered_job_is_followed_to_its_end_with_nobody_else_connected() {
    let rt = tokio::runtime::Builder::new_current_thread()
        .enable_time()
        .build()
        .unwrap();
    rt.block_on(async {
        let client = Arc::new(FakeClient::default());
        let request = DevqConfig::default()
            .request(JobSpec {
                argv: vec!["cargo".into(), "test".into()],
                cpu: Some("2".into()),
                memory: Some("4GiB".into()),
                ..JobSpec::default()
            })
            .unwrap();
        let sub = client.submit(&request).await.unwrap();
        let mut e = entry(9, "short-lived-shell", "unit-test", &["cargo", "test"]);
        e.job = sub.job_id;
        e.attempt = client.status(sub.job_id).await.unwrap().attempt.id;

        let mut link = spawn(client.clone(), Duration::from_secs(2));
        link.register(e.clone());
        drop(e);

        let mut seen = vec![next_state(&mut link).await];
        client
            .set_state(sub.job_id, JobState::Submitted, None)
            .unwrap();
        client
            .set_state(sub.job_id, JobState::Running, None)
            .unwrap();
        while seen.last() != Some(&JobState::Running) {
            seen.push(next_state(&mut link).await);
        }
        client
            .set_state(sub.job_id, JobState::Collecting, None)
            .unwrap();
        client
            .set_state(sub.job_id, JobState::Succeeded, None)
            .unwrap();
        while seen.last() != Some(&JobState::Succeeded) {
            seen.push(next_state(&mut link).await);
        }
        assert_eq!(seen.first(), Some(&JobState::Queued));
        assert_eq!(seen.last(), Some(&JobState::Succeeded));
    });
}

fn press(r: &mut Rig, code: K) {
    busfactory_tui::app::terminal_events(
        vec![crossterm::event::Event::Key(
            crossterm::event::KeyEvent::new(code, crossterm::event::KeyModifiers::NONE),
        )],
        &mut r.app,
        &mut r.ui,
        &mut r.input,
        &mut busfactory_tui::app::CtrlC::default(),
        false,
        std::time::Instant::now(),
        &mut |app, m| app.step(m),
    )
    .unwrap();
    r.settle();
}

fn told(r: &mut Rig, n: u32) -> Result<serde_json::Value, String> {
    let e = entry(n, "claude-code", "unit-test", &["cargo", "test"]);
    let (reply, mut rx) = tokio::sync::oneshot::channel();
    let ask = busfactory_core::remote::Ask::DevqRegister {
        job: e.job.to_string(),
        attempt: e.attempt.to_string(),
        submitter: e.origin,
        profile: e.profile,
        argv: e.argv,
        workspace: e.workspace,
    };
    let call = busfactory_core::remote::Remote::Call {
        client: "editor".into(),
        ask,
        reply,
    };
    busfactory_tui::remote::handle(&mut r.app, &mut r.ui, call, false, &mut |app, m| {
        app.step(m)
    })
    .unwrap();
    rx.try_recv().unwrap()
}

#[test]
fn clearing_the_ended_jobs_frees_their_place_in_the_session_table() {
    let mut r = open((110, 32));
    for n in 0..256 {
        told(&mut r, n).unwrap();
    }
    for e in r.ui.take_devq_registered() {
        r.ui.devq.apply(Update::Registered(e.clone()));
        r.ui.devq.apply(Update::Followed(
            e.job,
            Ok(Box::new(status_of(&e, JobState::Succeeded, None))),
        ));
    }
    assert!(told(&mut r, 300).is_err(), "the table is full");
    press(&mut r, K::Char('c'));
    assert!(!r.text().contains("shell jobs"), "{}", r.text());
    assert!(
        r.ui.devq_jobs.is_empty(),
        "{:?}",
        r.ui.devq_jobs.keys().collect::<Vec<_>>()
    );
    assert_eq!(told(&mut r, 300).unwrap()["accepted"], true);
}
