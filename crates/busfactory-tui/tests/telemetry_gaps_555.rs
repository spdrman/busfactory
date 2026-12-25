use std::fs;
use std::sync::Arc;
use std::time::Duration;

use busfactory_core::{KeyCode, KeyEvent};
use busfactory_tui::telemetry::{Filter, Kind, Row, Telemetry};
use busfactory_tui::telemetry_host::{scan, Host, Runner};
use busfactory_tui::telemetry_screen::{render, spawn, Effect, TelemetryScreen, Update};
use ratatui::buffer::Buffer;
use ratatui::layout::Rect;

const HOUR: u64 = 3_600_000;
const NOW: u64 = 100 * HOUR;

type Reply = dyn Fn(&Host, &str) -> Result<String, String> + Send + Sync;

struct Answers(Box<Reply>);

impl Runner for Answers {
    fn run(&self, host: &Host, script: &str) -> Result<String, String> {
        (self.0)(host, script)
    }
}

fn local(root: &std::path::Path) -> Host {
    Host {
        name: "mac".into(),
        ssh: None,
        roots: vec![root.to_string_lossy().into_owned()],
    }
}

fn row(host: &str, path: &str, bytes: u64, session: Option<&str>) -> Row {
    Row {
        host: host.into(),
        path: path.into(),
        kind: Kind::Dir,
        bytes,
        created_ms: NOW - 50 * HOUR,
        touched_ms: NOW - 50 * HOUR,
        session: session.map(str::to_owned),
        session_cwd: false,
        container_in_use: false,
        retained: false,
        error: None,
    }
}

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

fn text(s: &TelemetryScreen, height: u16) -> String {
    let area = Rect::new(0, 0, 110, height);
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
fn a_process_working_inside_a_row_is_the_session_that_made_it() {
    let dir = tempfile::tempdir().unwrap();
    let ws = dir.path().join("workspace");
    fs::create_dir_all(ws.join("a/sub")).unwrap();
    fs::create_dir_all(ws.join("b")).unwrap();
    fs::create_dir_all(ws.join("c")).unwrap();
    let lsof = format!(
        "p7\ncclaude\nn{}\np9\nn{}\n",
        ws.join("a/sub").display(),
        ws.join("c").display()
    );
    let runner = Answers(Box::new(move |_, s| {
        Ok(if s.contains("lsof") {
            lsof.clone()
        } else {
            String::new()
        })
    }));
    let own = vec![(
        "busfactory:1".to_owned(),
        ws.join("b").to_string_lossy().into_owned(),
    )];
    let rows = scan(&local(&ws), &runner, 0, &own).unwrap();
    let find = |n: &str| rows.iter().find(|r| r.path.ends_with(n)).unwrap();
    assert_eq!(find("/a").session.as_deref(), Some("claude:7"));
    assert_eq!(find("/b").session.as_deref(), Some("busfactory:1"));
    assert_eq!(find("/c").session.as_deref(), Some("9"));
}

#[test]
fn a_session_sitting_above_a_row_does_not_claim_it() {
    let dir = tempfile::tempdir().unwrap();
    let ws = dir.path().join("workspace");
    fs::create_dir_all(ws.join("a")).unwrap();
    let own = vec![("busfactory:1".to_owned(), ws.to_string_lossy().into_owned())];
    let runner = Answers(Box::new(|_, _| Ok(String::new())));
    let rows = scan(&local(&ws), &runner, 0, &own).unwrap();
    assert_eq!(rows[0].session, None);
}

#[test]
fn a_rescan_keeps_the_recorded_session_and_fills_a_missing_one() {
    let mut t = Telemetry::default();
    t.scan(vec![
        row("mac", "/w/a", 1, Some("claude:7")),
        row("mac", "/w/b", 1, None),
    ]);
    t.scan(vec![
        row("mac", "/w/a", 2, Some("other:1")),
        row("mac", "/w/b", 2, Some("claude:8")),
    ]);
    let get = |p: &str| t.rows.iter().find(|r| r.path == p).unwrap();
    assert_eq!(get("/w/a").session.as_deref(), Some("claude:7"));
    assert_eq!(get("/w/b").session.as_deref(), Some("claude:8"));
}

#[test]
fn the_session_filter_cycles_through_the_sessions_and_the_screen_shows_it() {
    let mut s = TelemetryScreen::default();
    s.tick(NOW);
    s.apply(Update::Scanned(vec![
        row("mac", "/w/a", 3, Some("claude:7")),
        row("mac", "/w/b", 2, Some("busfactory:1")),
        row("mac", "/w/c", 1, None),
    ]));
    assert!(text(&s, 24).contains("claude:7"));
    s.key(press('S'));
    assert_eq!(s.filter.session.as_deref(), Some("busfactory:1"));
    let shown = text(&s, 24);
    assert!(shown.contains("/w/b") && !shown.contains("/w/a "));
    s.key(press('S'));
    assert_eq!(s.filter.session.as_deref(), Some("claude:7"));
    s.key(press('S'));
    assert_eq!(s.filter.session, None);
    let _ = Filter::default();
}

#[test]
fn sync_drops_rows_that_left_the_disk_for_the_hosts_that_were_checked() {
    let mut t = Telemetry::default();
    t.scan(vec![
        row("mac", "/w/gone", 1, None),
        row("mac", "/w/stays", 1, None),
        row("nas", "/w/unchecked", 1, None),
    ]);
    t.sync(
        &["mac".to_owned()],
        vec![
            row("mac", "/w/stays", 5, None),
            row("mac", "/w/new", 1, None),
        ],
    );
    let mut paths: Vec<_> = t.rows.iter().map(|r| r.path.as_str()).collect();
    paths.sort();
    assert_eq!(paths, ["/w/new", "/w/stays", "/w/unchecked"]);
    assert_eq!(
        t.rows.iter().find(|r| r.path == "/w/stays").unwrap().bytes,
        5
    );
}

#[test]
fn a_checked_host_with_nothing_left_loses_all_its_rows() {
    let mut t = Telemetry::default();
    t.scan(vec![
        row("mac", "/w/a", 1, None),
        row("nas", "/w/b", 1, None),
    ]);
    t.sync(&["mac".to_owned()], Vec::new());
    assert_eq!(t.rows.len(), 1);
    assert_eq!(t.rows[0].host, "nas");
}

#[test]
fn the_screen_drops_vanished_rows_on_a_rescan() {
    let mut s = TelemetryScreen::default();
    s.tick(NOW);
    s.apply(Update::Scanned(vec![
        row("mac", "/w/a", 3, None),
        row("mac", "/w/b", 2, None),
        row("nas", "/w/c", 1, None),
    ]));
    s.apply(Update::Scanned(vec![row("mac", "/w/a", 3, None)]));
    let mut paths: Vec<_> = s.t.rows.iter().map(|r| r.path.as_str()).collect();
    paths.sort();
    assert_eq!(paths, ["/w/a", "/w/c"]);
    s.apply(Update::Emptied(vec!["nas".into()]));
    assert_eq!(s.t.rows.len(), 1);
}

struct Mixed;

impl Runner for Mixed {
    fn run(&self, host: &Host, _script: &str) -> Result<String, String> {
        match host.ssh {
            Some(_) => Err("unreachable".into()),
            None => Ok(String::new()),
        }
    }
}

#[tokio::test]
async fn a_rescan_through_the_io_task_forgets_deleted_dirs_but_not_unreachable_hosts() {
    let dir = tempfile::tempdir().unwrap();
    let ws = dir.path().join("workspace");
    fs::create_dir_all(ws.join("a")).unwrap();
    fs::create_dir_all(ws.join("b")).unwrap();
    let hosts = vec![
        local(&ws),
        Host {
            name: "far".into(),
            ssh: Some("x@y".into()),
            roots: vec!["~/workspace".into()],
        },
    ];
    let mut link = spawn(hosts, Arc::new(Mixed), Vec::new());
    let mut s = TelemetryScreen::default();
    s.tick(NOW);
    s.t.scan(vec![row("far", "/remote/kept", 1, None)]);
    for _ in 0..2 {
        link.send(Effect::Scan);
        loop {
            let u = tokio::time::timeout(Duration::from_secs(10), link.updates.recv())
                .await
                .unwrap()
                .unwrap();
            let failed = matches!(u, Update::Failed(_));
            s.apply(u);
            if failed {
                break;
            }
        }
        if s.t.rows.iter().any(|r| r.path.ends_with("/b")) {
            fs::remove_dir_all(ws.join("b")).unwrap();
        }
    }
    let mut paths: Vec<_> =
        s.t.rows
            .iter()
            .map(|r| r.path.rsplit('/').next().unwrap().to_owned())
            .collect();
    paths.sort();
    assert_eq!(paths, ["a", "kept"]);
}

fn plan_screen(n: usize) -> TelemetryScreen {
    let mut s = TelemetryScreen::default();
    s.tick(NOW);
    s.apply(Update::Scanned(
        (0..n)
            .map(|i| {
                row(
                    "mac",
                    &format!("/w/row{i:03}"),
                    1_000_000_000 - i as u64,
                    None,
                )
            })
            .collect(),
    ));
    s.key(press('d'));
    s
}

#[test]
fn the_dry_run_header_counts_every_row_and_the_footer_says_what_is_shown() {
    let s = plan_screen(60);
    let shown = text(&s, 24);
    assert!(shown.contains("60 rows"));
    assert!(shown.contains("row 1 of 60"));
    assert!(shown.contains("/w/row000"));
    assert!(!shown.contains("/w/row059"));
}

#[test]
fn the_dry_run_scrolls_so_every_row_can_be_read() {
    let mut s = plan_screen(60);
    let mut seen = std::collections::BTreeSet::new();
    for _ in 0..60 {
        for l in text(&s, 24).lines() {
            if let Some(i) = l.find("/w/row") {
                seen.insert(l[i..i + 9].to_owned());
            }
        }
        s.key(code(KeyCode::Down));
    }
    assert_eq!(seen.len(), 60);
    assert!(text(&s, 24).contains("row 60 of 60"));
}

#[test]
fn page_keys_and_k_move_the_dry_run_cursor_and_the_plan_stays_intact() {
    let mut s = plan_screen(60);
    s.key(code(KeyCode::PageDown));
    assert_eq!(s.plan_cursor, 10);
    s.key(press('j'));
    assert_eq!(s.plan_cursor, 11);
    s.key(code(KeyCode::PageUp));
    s.key(press('k'));
    assert_eq!(s.plan_cursor, 0);
    for _ in 0..200 {
        s.key(code(KeyCode::Down));
    }
    assert_eq!(s.plan_cursor, 59);
    assert_eq!(s.plan.as_ref().unwrap().len(), 60);
    assert!(s.key(press('y')).is_some());
}

#[test]
fn a_new_dry_run_starts_at_the_top() {
    let mut s = plan_screen(60);
    for _ in 0..30 {
        s.key(code(KeyCode::Down));
    }
    s.key(press('o'));
    assert_eq!(s.plan_cursor, 0);
}

#[test]
fn a_retained_row_that_misses_one_scan_comes_back_retained_and_stays_out_of_the_dry_run() {
    let mut t = Telemetry::default();
    let mut box_row = row("mac", "keepme", 7, None);
    box_row.kind = Kind::DockerContainer;
    t.scan(vec![box_row.clone(), row("mac", "/w/a", 1, None)]);
    t.set_retained(&[("mac".to_owned(), "keepme".to_owned())], true);
    t.sync(&["mac".to_owned()], vec![row("mac", "/w/a", 1, None)]);
    t.sync(
        &["mac".to_owned()],
        vec![box_row, row("mac", "/w/a", 1, None)],
    );
    let back = t.rows.iter().find(|r| r.path == "keepme").unwrap();
    assert!(back.retained);
    assert!(t.dry_run(NOW, true).iter().all(|p| p.path != "keepme"));
}

#[test]
fn a_retained_row_stays_retained_on_screen_when_docker_drops_out_of_one_rescan() {
    let mut s = TelemetryScreen::default();
    s.tick(NOW);
    let mut volume = row("mac", "keepvol", 9, None);
    volume.kind = Kind::DockerVolume;
    s.apply(Update::Scanned(vec![
        volume.clone(),
        row("mac", "/w/a", 1, None),
    ]));
    s.key(press(' '));
    assert!(
        s.t.rows
            .iter()
            .find(|r| r.path == "keepvol")
            .unwrap()
            .retained
    );
    s.apply(Update::Scanned(vec![row("mac", "/w/a", 1, None)]));
    s.apply(Update::Scanned(vec![volume, row("mac", "/w/a", 1, None)]));
    s.key(press('d'));
    let plan = s.plan.clone().unwrap();
    assert!(plan.iter().all(|p| p.path != "keepvol"));
    assert!(plan.iter().any(|p| p.path == "/w/a"));
}

#[test]
fn a_remote_row_is_not_claimed_by_a_local_session_on_the_same_path() {
    let far = Host {
        name: "far".into(),
        ssh: Some("x@y".into()),
        roots: vec!["/w".into()],
    };
    let runner = Answers(Box::new(|_, s| {
        Ok(if s.contains("ROOT=") {
            "ROOT=/w\na\t1\t0\t0\td\t-\n".to_owned()
        } else {
            String::new()
        })
    }));
    let own = vec![("busfactory:1".to_owned(), "/w/a".to_owned())];
    let rows = scan(&far, &runner, 0, &own).unwrap();
    assert_eq!(rows.len(), 1);
    assert_eq!(rows[0].path, "/w/a");
    assert_eq!(rows[0].session, None);
}
