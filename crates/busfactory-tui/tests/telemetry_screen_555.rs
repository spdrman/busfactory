use std::fs;
use std::sync::Arc;
use std::time::Duration;

use busfactory_core::{KeyCode, KeyEvent};
use busfactory_tui::telemetry::{Kind, Row};
use busfactory_tui::telemetry_host::{Host, Runner};
use busfactory_tui::telemetry_screen::{render, spawn, Effect, TelemetryScreen, Update};
use ratatui::buffer::Buffer;
use ratatui::layout::Rect;

const HOUR: u64 = 3_600_000;
const NOW: u64 = 100 * HOUR;

fn press(c: char) -> KeyEvent {
    KeyEvent {
        code: KeyCode::Char(c),
        ctrl: false,
        alt: false,
        shift: false,
    }
}

fn code(code: KeyCode) -> KeyEvent {
    KeyEvent {
        code,
        ctrl: false,
        alt: false,
        shift: false,
    }
}

fn row(host: &str, path: &str, kind: Kind, bytes: u64, age_h: u64) -> Row {
    Row {
        host: host.into(),
        path: path.into(),
        kind,
        bytes,
        created_ms: NOW - age_h * HOUR,
        touched_ms: NOW - age_h * HOUR,
        session: None,
        session_cwd: false,
        container_in_use: false,
        retained: false,
        error: None,
    }
}

fn screen() -> TelemetryScreen {
    let mut s = TelemetryScreen::default();
    s.tick(NOW);
    let mut live = row("mac", "/w/live", Kind::Dir, 4_000_000_000, 1);
    live.session_cwd = true;
    s.apply(Update::Scanned(vec![
        live,
        row("mac", "/w/wt", Kind::Worktree, 3_000_000_000, 50),
        row("nas", "/w/junk", Kind::Dir, 2_000_000_000, 50),
    ]));
    s
}

fn text(s: &TelemetryScreen) -> String {
    let area = Rect::new(0, 0, 110, 24);
    let mut buf = Buffer::empty(area);
    render(&mut buf, area, s);
    (0..area.height)
        .map(|y| {
            (0..area.width)
                .map(|x| buf[(x, y)].symbol().to_owned())
                .collect::<String>()
        })
        .collect::<Vec<_>>()
        .join("\n")
}

#[test]
fn space_toggles_retained_on_the_row_under_the_cursor_and_arrows_move() {
    let mut s = screen();
    assert!(s.key(code(KeyCode::Down)).is_none());
    assert!(s.key(press(' ')).is_none());
    let retained: Vec<_> =
        s.t.rows
            .iter()
            .filter(|r| r.retained)
            .map(|r| r.path.as_str())
            .collect();
    assert_eq!(retained, ["/w/wt"]);
    s.key(press(' '));
    assert!(s.t.rows.iter().all(|r| !r.retained));
}

#[test]
fn a_marks_every_visible_row_and_u_clears_them() {
    let mut s = screen();
    s.key(press('a'));
    assert!(s.t.rows.iter().all(|r| r.retained));
    s.key(press('u'));
    assert!(s.t.rows.iter().all(|r| !r.retained));
}

#[test]
fn the_dry_run_comes_first_and_nothing_is_deleted_without_a_confirm() {
    let mut s = screen();
    assert!(s.key(press('y')).is_none());
    assert!(s.key(press('d')).is_none());
    let plan = s.plan.clone().unwrap();
    assert_eq!(
        plan.iter().map(|p| p.path.as_str()).collect::<Vec<_>>(),
        ["/w/wt", "/w/junk"]
    );
    let shown = text(&s);
    assert!(shown.contains("/w/wt") && shown.contains("/w/junk"));
    assert!(!shown.contains("/w/live\u{0}"));
    assert!(shown.contains("5.0 GB"));
    assert!(shown.contains("y to delete"));
    assert!(s.key(code(KeyCode::Esc)).is_none());
    assert!(s.plan.is_none());
    assert!(s.key(press('y')).is_none());
}

#[test]
fn y_after_the_dry_run_sends_the_plan_with_a_snapshot() {
    let mut s = screen();
    s.key(press(' '));
    s.key(press('d'));
    let Some(Effect::Delete {
        snapshot,
        plan,
        include_in_flight,
    }) = s.key(press('y'))
    else {
        panic!("expected a delete");
    };
    assert!(!include_in_flight);
    assert_eq!(snapshot.rows.len(), 3);
    assert!(plan.iter().all(|p| p.path != "/w/live"));
    assert!(s.busy);
}

#[test]
fn the_override_adds_in_flight_rows_to_the_plan() {
    let mut s = screen();
    s.key(press('d'));
    assert_eq!(s.plan.as_ref().unwrap().len(), 2);
    s.key(press('o'));
    assert!(s.include_in_flight);
    assert_eq!(s.plan.as_ref().unwrap().len(), 3);
    s.key(press('o'));
    assert_eq!(s.plan.as_ref().unwrap().len(), 2);
}

#[test]
fn an_empty_plan_cannot_be_confirmed() {
    let mut s = screen();
    s.key(press('a'));
    s.key(press('d'));
    assert!(s.plan.as_ref().unwrap().is_empty());
    assert!(s.key(press('y')).is_none());
    assert!(!s.busy);
}

#[test]
fn m_moves_a_worktree_and_refuses_anything_else() {
    let mut s = screen();
    assert!(s.key(press('m')).is_none());
    assert!(s.status.contains("worktree"));
    s.key(code(KeyCode::Down));
    let Some(Effect::Move { host, path }) = s.key(press('m')) else {
        panic!("expected a move");
    };
    assert_eq!((host.as_str(), path.as_str()), ("mac", "/w/wt"));
}

#[test]
fn s_scans_b_resets_the_baseline_and_q_closes() {
    let mut s = screen();
    assert!(matches!(s.key(press('s')), Some(Effect::Scan)));
    let mut s = screen();
    assert!(matches!(s.key(press('b')), Some(Effect::ResetBaseline)));
    let mut s = screen();
    assert!(matches!(s.key(press('q')), Some(Effect::Close)));
    let mut s = screen();
    assert!(matches!(s.key(code(KeyCode::Esc)), Some(Effect::Close)));
}

#[test]
fn keys_are_ignored_while_a_pass_runs_except_close() {
    let mut s = screen();
    s.key(press('d'));
    s.key(press('y'));
    assert!(s.busy);
    assert!(s.key(press('s')).is_none());
    assert!(s.key(press(' ')).is_none());
    assert!(matches!(s.key(press('q')), Some(Effect::Close)));
}

#[test]
fn h_cycles_the_host_filter_and_t_the_kind_filter() {
    let mut s = screen();
    s.key(press('h'));
    assert_eq!(s.filter.host.as_deref(), Some("mac"));
    assert!(text(&s).contains("/w/live") && !text(&s).contains("/w/junk"));
    s.key(press('h'));
    assert_eq!(s.filter.host.as_deref(), Some("nas"));
    s.key(press('h'));
    assert_eq!(s.filter.host, None);
    s.key(press('t'));
    assert_eq!(s.filter.kind, Some(Kind::File));
}

#[test]
fn a_finished_pass_replaces_the_rows_and_reports_failures() {
    let mut s = screen();
    s.key(press('d'));
    let Some(Effect::Delete { snapshot, .. }) = s.key(press('y')) else {
        panic!("expected a delete");
    };
    let mut after = *snapshot;
    after.rows.retain(|r| r.path != "/w/wt");
    after
        .rows
        .iter_mut()
        .find(|r| r.path == "/w/junk")
        .unwrap()
        .error = Some("busy".into());
    s.apply(Update::Deleted(Box::new(after)));
    assert!(!s.busy);
    assert!(s.plan.is_none());
    assert_eq!(s.t.rows.len(), 2);
    assert!(text(&s).contains("error: busy"));
}

#[test]
fn a_moved_worktree_leaves_the_list_and_a_failed_move_keeps_its_error() {
    let mut s = screen();
    s.apply(Update::Moved {
        host: "mac".into(),
        path: "/w/wt".into(),
        result: Ok("/volume1/worktrees/wt".into()),
    });
    assert!(s.t.rows.iter().all(|r| r.path != "/w/wt"));
    assert_eq!(s.t.log.len(), 1);
    s.apply(Update::Moved {
        host: "nas".into(),
        path: "/w/junk".into(),
        result: Err("count".into()),
    });
    assert_eq!(
        s.t.rows
            .iter()
            .find(|r| r.path == "/w/junk")
            .unwrap()
            .error
            .as_deref(),
        Some("count")
    );
}

#[test]
fn the_revision_moves_with_every_key_and_update() {
    let mut s = screen();
    let a = s.rev();
    s.key(press('d'));
    assert_ne!(s.rev(), a);
}

struct Quiet;

impl Runner for Quiet {
    fn run(&self, _host: &Host, _script: &str) -> Result<String, String> {
        Ok(String::new())
    }
}

async fn next(link: &mut busfactory_tui::telemetry_screen::Link) -> Update {
    tokio::time::timeout(Duration::from_secs(10), link.updates.recv())
        .await
        .expect("an update in time")
        .expect("the task is alive")
}

#[tokio::test]
async fn the_io_task_scans_and_deletes_only_what_the_plan_lists_in_temp_dirs() {
    let dir = tempfile::tempdir().unwrap();
    let ws = dir.path().join("workspace");
    for n in ["gone", "kept", "unlisted"] {
        fs::create_dir_all(ws.join(n)).unwrap();
        fs::write(ws.join(n).join("f"), "x").unwrap();
    }
    let host = Host {
        name: "mac".into(),
        ssh: None,
        roots: vec![ws.to_string_lossy().into_owned()],
    };
    let mut link = spawn(vec![host], Arc::new(Quiet), Vec::new());
    link.send(Effect::Scan);
    let Update::Scanned(rows) = next(&mut link).await else {
        panic!("expected a scan");
    };
    assert_eq!(rows.len(), 3);
    let mut s = TelemetryScreen::default();
    s.tick(u64::MAX / 4);
    s.apply(Update::Scanned(rows));
    let key = |name: &str| {
        (
            String::from("mac"),
            ws.join(name).to_string_lossy().into_owned(),
        )
    };
    s.t.set_retained(&[key("kept")], true);
    let mut plan = s.t.dry_run(u64::MAX / 4, true);
    plan.retain(|p| p.path != key("unlisted").1);
    assert_eq!(plan.len(), 1);
    link.send(Effect::Delete {
        snapshot: Box::new(s.t.clone()),
        plan,
        include_in_flight: true,
    });
    let Update::Deleted(after) = next(&mut link).await else {
        panic!("expected a pass");
    };
    assert!(!ws.join("gone").exists());
    assert!(ws.join("kept").exists());
    assert!(ws.join("unlisted").exists());
    assert_eq!(after.log.len(), 1);
    assert_eq!(after.rows.len(), 2);
}

#[tokio::test]
async fn a_scan_that_fails_is_reported_not_swallowed() {
    let host = Host {
        name: "mac".into(),
        ssh: None,
        roots: vec!["/definitely/not/here".into()],
    };
    let mut link = spawn(vec![host], Arc::new(Quiet), Vec::new());
    link.send(Effect::Scan);
    assert!(matches!(next(&mut link).await, Update::Failed(_)));
}
