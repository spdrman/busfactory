mod common;

use busfactory_core::*;
use busfactory_devq_core::api::WorkersResponse;
use busfactory_devq_core::config::{DevqConfig, JobSpec};
use busfactory_devq_core::{
    Arch, AttemptStatus, Availability, JobState, JobStatus, Platform, ResourceRequest, WorkerInfo,
};
use busfactory_tui::Theme;
use busfactory_tui::devq::{Devq, Effect, Pool, Update};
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
            leftover_note: None,
            cache_start: None,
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

const BOX: &str = "bench-box";

fn with_worker() -> Pool {
    let mut w = worker("w9", BOX, Availability::Ready, Some(res("2", "4GiB")));
    w.labels = vec!["bench".to_owned()];
    w.held_back = Some("waits for disk (io pressure 52%)".to_owned());
    w.ineligible_reasons = Vec::new();
    Pool {
        jobs: vec![job(1, JobState::Succeeded, &["cargo", "test"], None, None)],
        more: false,
        workers: WorkersResponse {
            workers: vec![w],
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

fn shown_workers() -> Rig {
    let mut r = open((120, 40), Theme::recording());
    show(&mut r, with_worker());
    r
}

fn double_click_on(r: &mut Rig, needle: &str) {
    let (x, y) = r
        .find(needle)
        .unwrap_or_else(|| panic!("{needle:?} not on screen:\n{}", r.text()));
    r.down(x, y);
    r.up(x, y);
    r.down(x, y);
    r.up(x, y);
    r.settle();
}

#[test]
fn issue_724_a_double_click_on_a_worker_opens_its_detail() {
    let mut r = shown_workers();
    assert!(!r.text().contains("Worker detail"), "{}", r.text());
    double_click_on(&mut r, BOX);
    let text = r.text();
    assert!(text.contains("Worker detail"), "{text}");
    assert!(text.contains(BOX), "{text}");
}

#[test]
fn issue_724_the_detail_shows_labels_load_and_why_the_node_is_held_back() {
    let mut r = shown_workers();
    double_click_on(&mut r, BOX);
    let text = r.text();
    assert!(text.contains("labels"), "{text}");
    assert!(text.contains("bench"), "{text}");
    assert!(text.contains("waits for disk (io pressure 52%)"), "{text}");
    assert!(text.contains("no load report"), "{text}");
}

#[test]
fn issue_724_a_field_the_worker_has_no_value_for_says_not_set() {
    let mut r = shown_workers();
    double_click_on(&mut r, BOX);
    let text = r.text();
    assert!(text.contains("disk"), "{text}");
    assert!(text.contains("not set"), "{text}");
}

#[test]
fn issue_724_a_single_click_does_not_open_the_detail() {
    let mut r = shown_workers();
    let (x, y) = r.find(BOX).expect("the worker is listed");
    r.down(x, y);
    r.up(x, y);
    r.settle();
    assert!(!r.text().contains("Worker detail"), "{}", r.text());
}

#[test]
fn issue_724_escape_closes_the_detail() {
    let mut r = shown_workers();
    double_click_on(&mut r, BOX);
    assert!(r.text().contains("Worker detail"), "{}", r.text());
    r.key(K::Esc);
    r.settle();
    assert!(!r.text().contains("Worker detail"), "{}", r.text());
}
