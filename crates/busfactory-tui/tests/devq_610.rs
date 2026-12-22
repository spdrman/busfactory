mod common;

use busfactory_core::*;
use busfactory_devq_core::api::WorkersResponse;
use busfactory_devq_core::config::{DevqConfig, JobSpec};
use busfactory_devq_core::{
    Arch, AttemptStatus, Availability, JobState, JobStatus, Platform, ResourceRequest, WorkerInfo,
};
use busfactory_tui::devq::{Devq, Effect, Pool, Update};
use busfactory_tui::Theme;
use common::*;
use crossterm::event::{KeyCode as K, MouseEventKind};

const T0: u64 = 1_000_000_000;

fn res(cpu: &str, memory: &str) -> ResourceRequest {
    ResourceRequest::parse(cpu, memory).unwrap()
}

fn job(
    n: u32,
    state: JobState,
    argv: &[&str],
    worker: Option<&str>,
    reason: Option<&str>,
) -> JobStatus {
    let request = DevqConfig::default()
        .request(JobSpec {
            argv: argv.iter().map(|a| (*a).to_owned()).collect(),
            cpu: Some("2".into()),
            memory: Some("4GiB".into()),
            idempotency_key: Some(format!("k{n}")),
            project: Some("busfactory".into()),
            ..JobSpec::default()
        })
        .unwrap();
    let id = format!("019a000000007000800000000000{n:04}")
        .parse()
        .unwrap();
    let created = T0 - u64::from(100 - n) * 60_000;
    JobStatus {
        id,
        state,
        reason: reason.map(str::to_owned),
        attempt: AttemptStatus {
            id: format!("019b000000007000800000000000{n:04}")
                .parse()
                .unwrap(),
            number: 1,
            state,
            worker_id: worker.map(str::to_owned),
            created_at_ms: created,
            started_at_ms: worker.map(|_| created + 5_000),
            finished_at_ms: state.is_terminal().then_some(created + 65_000),
            outcome: None,
            peak_memory_bytes: None,
            cpu_usec: None,
            freed_bytes: None,
        },
        request,
        principal: "local".into(),
        created_at_ms: created,
        updated_at_ms: created,
        hint: None,
        placement: None,
    }
}

fn worker(
    id: &str,
    host: &str,
    availability: Availability,
    reserved: Option<ResourceRequest>,
) -> WorkerInfo {
    WorkerInfo {
        id: id.into(),
        hostname: host.into(),
        platform: Platform { arch: Arch::Amd64 },
        eligible: true,
        availability,
        total: res("8", "16GiB"),
        reserved,
        observed_at_ms: T0,
        ineligible_reasons: Vec::new(),
        guard: None,
        held_back: None,
        hosts_coordinator: false,
        host: None,
        availability_reason: None,
        disk: None,
        labels: Vec::new(),
        gpus: Default::default(),
        load: None,
    }
}

fn open(size: (u16, u16), theme: Theme) -> Rig {
    let mut r = Rig::new(session(), size, theme);
    r.type_text("/devq");
    r.key(K::Enter);
    assert_eq!(modal(&r).as_deref(), Some("devq"));
    r.ui.devq.tick(T0);
    r
}

fn show(r: &mut Rig, pool: Pool) {
    r.ui.devq.apply(Update::Pool(Ok(pool)));
    r.settle();
}

fn key(d: &mut Devq, code: KeyCode) -> Option<Effect> {
    d.key(busfactory_core::KeyEvent {
        code,
        ctrl: false,
        alt: false,
        shift: false,
    })
}

const COMMAND_TAIL: &str = "ENDOFCOMMAND";
const REASON_TAIL: &str = "ENDOFREASON";
const HOST: &str = "build-host-with-a-very-long-name-for-the-tooltip";

fn long_command() -> Vec<&'static str> {
    let mut all = vec![
        "cargo",
        "test",
        "--workspace",
        "--features",
        "alpha-feature-flag",
    ];
    all.extend([
        "--exclude",
        "some-crate-with-a-long-name",
        "--",
        "--nocapture",
        "--test-threads",
        "1",
    ]);
    all.extend([
        "filler-argument-one",
        "filler-argument-two",
        "filler-argument-three",
        "filler-argument-four",
    ]);
    all.extend([
        "filler-argument-five",
        "filler-argument-six",
        "filler-argument-seven",
        "filler-argument-eight",
    ]);
    all.push(COMMAND_TAIL);
    all
}

fn pool(argv: &[&str]) -> Pool {
    let reason = format!("no report from the runner: task: non-zero exit (205) and then some more words to pad it out until it is long {REASON_TAIL}");
    Pool {
        jobs: vec![job(
            1,
            JobState::InfrastructureFailed,
            argv,
            Some("w1"),
            Some(&reason),
        )],
        more: false,
        workers: WorkersResponse {
            workers: vec![worker(
                "w1",
                HOST,
                Availability::Ready,
                Some(res("2", "4GiB")),
            )],
            observed_at_ms: T0,
            backend_healthy: true,
            backend_error: None,
            gone: Vec::new(),
            pool_now: ResourceRequest::default(),
            pool_peak_24h: ResourceRequest::default(),
            degraded: Vec::new(),
            sweeps: Vec::new(),
        },
        observed_at_ms: T0,
    }
}

fn shown(size: (u16, u16)) -> Rig {
    shown_with(size, &long_command())
}

fn shown_with(size: (u16, u16), argv: &[&str]) -> Rig {
    let mut r = open(size, Theme::recording());
    show(&mut r, pool(argv));
    r
}

fn rest_on(r: &mut Rig, needle: &str) -> String {
    let (x, y) = r
        .find(needle)
        .unwrap_or_else(|| panic!("{needle:?} not on screen:\n{}", r.text()));
    r.hover(x, y);
    r.advance(500);
    r.text()
}

#[test]
fn a_cut_command_shows_in_full_on_hover_at_80_columns_610() {
    let mut r = shown((80, 24));
    assert!(
        !r.text().contains(COMMAND_TAIL),
        "the command is cut:\n{}",
        r.text()
    );
    let text = rest_on(&mut r, "cargo test");
    assert!(
        text.contains(COMMAND_TAIL),
        "no tooltip with the whole command:\n{text}"
    );
    assert!(text.contains("filler-argument-eight"), "{text}");
}

#[test]
fn a_cut_reason_shows_in_full_on_hover_610() {
    let mut r = shown((80, 24));
    assert!(
        !r.text().contains(REASON_TAIL),
        "the reason is cut:\n{}",
        r.text()
    );
    let text = rest_on(&mut r, "reason:");
    assert!(
        text.contains(REASON_TAIL),
        "no tooltip with the whole reason:\n{text}"
    );
    assert!(text.contains("(205)"), "{text}");
}

#[test]
fn a_cut_command_and_reason_show_in_full_on_hover_at_120_columns_610() {
    let mut r = shown((120, 40));
    let text = rest_on(&mut r, "cargo test");
    assert!(
        text.contains(COMMAND_TAIL),
        "no tooltip with the whole command:\n{text}"
    );
    assert!(
        text.contains(REASON_TAIL),
        "no tooltip with the reason:\n{text}"
    );
}

#[test]
fn a_cut_worker_name_shows_in_full_on_hover_610() {
    let mut r = shown((80, 24));
    assert!(!r.text().contains(HOST), "{}", r.text());
    let text = rest_on(&mut r, "build-host");
    assert!(
        text.contains(HOST),
        "no tooltip with the whole worker name:\n{text}"
    );
}

#[test]
fn a_cell_that_fits_stays_quiet_610() {
    let mut r = shown((80, 24));
    let before = r.text();
    let text = rest_on(&mut r, "00000001");
    assert_eq!(text, before, "a whole cell grew a pop-up");
    let text = rest_on(&mut r, "jobs  sort");
    assert!(text.contains("jobs  sort"));
}

#[test]
fn the_pop_up_goes_when_the_pointer_leaves_610() {
    let mut r = shown((80, 24));
    let before = r.text();
    rest_on(&mut r, "cargo test");
    r.hover(0, 0);
    r.advance(500);
    assert_eq!(r.text(), before);
}

#[test]
fn the_tip_key_shows_and_hides_the_selected_commands_text_610() {
    let mut r = shown((80, 24));
    assert!(!r.text().contains(COMMAND_TAIL));
    key(&mut r.ui.devq, KeyCode::Char('t'));
    r.settle();
    assert!(r.text().contains(COMMAND_TAIL), "{}", r.text());
    key(&mut r.ui.devq, KeyCode::Char('t'));
    r.settle();
    assert!(!r.text().contains(COMMAND_TAIL), "{}", r.text());
}

#[test]
fn a_tall_pop_up_scrolls_with_the_wheel_610() {
    let mut words = vec!["cargo"; 1];
    words.extend(std::iter::repeat_n("filler-argument-word", 110));
    words.push(COMMAND_TAIL);
    let mut r = shown_with((60, 24), &words);
    let (x, y) = r.find("00000001").expect("the job id is on screen");
    r.hover(x + 33, y);
    r.advance(500);
    let text = r.text();
    assert!(text.contains("wheel to scroll"), "{text}");
    assert!(!text.contains(COMMAND_TAIL), "{text}");
    for _ in 0..40 {
        r.mouse(MouseEventKind::ScrollDown, 0, 0);
    }
    assert!(r.text().contains(COMMAND_TAIL), "{}", r.text());
}
