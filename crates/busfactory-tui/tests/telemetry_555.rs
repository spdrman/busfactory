use busfactory_tui::telemetry::{render, Filter, Kind, Remover, Row, Telemetry};
use ratatui::buffer::Buffer;
use ratatui::layout::Rect;

const HOUR: u64 = 3_600_000;
const NOW: u64 = 100 * HOUR;

fn row(host: &str, path: &str, kind: Kind, bytes: u64, age_h: u64) -> Row {
    Row {
        host: host.into(),
        path: path.into(),
        kind,
        bytes,
        created_ms: NOW - age_h * HOUR,
        touched_ms: NOW - age_h * HOUR,
        session: Some("s1".into()),
        session_cwd: false,
        container_in_use: false,
        retained: false,
        error: None,
    }
}

#[derive(Default)]
struct Fake {
    removed: Vec<(String, String)>,
    fail: Vec<String>,
}

impl Remover for Fake {
    fn remove(&mut self, host: &str, path: &str, _kind: Kind) -> Result<(), String> {
        if self.fail.iter().any(|p| p == path) {
            return Err("busy".into());
        }
        self.removed.push((host.into(), path.into()));
        Ok(())
    }
}

fn key(host: &str, path: &str) -> (String, String) {
    (host.into(), path.into())
}

#[test]
fn only_net_new_rows_after_the_baseline_are_listed() {
    let mut t = Telemetry::default();
    let old = row("mac", "/w/old", Kind::Dir, 5, 50);
    t.reset_baseline(std::slice::from_ref(&old));
    t.scan(vec![old, row("mac", "/w/new", Kind::Dir, 7, 50)]);
    assert_eq!(t.rows.len(), 1);
    assert_eq!(t.rows[0].path, "/w/new");
}

#[test]
fn icloud_paths_are_skipped() {
    let mut t = Telemetry::default();
    t.scan(vec![
        row(
            "mac",
            "/Users/r/Library/Mobile Documents/com~apple~CloudDocs/x",
            Kind::Dir,
            9,
            50,
        ),
        row(
            "mac",
            "/Users/r/Library/CloudStorage/iCloudDrive/y",
            Kind::Dir,
            9,
            50,
        ),
        row("mac", "/Users/r/workspace/z", Kind::Dir, 9, 50),
    ]);
    assert_eq!(t.rows.len(), 1);
    assert_eq!(t.rows[0].path, "/Users/r/workspace/z");
}

#[test]
fn a_rescan_keeps_retained_and_does_not_duplicate() {
    let mut t = Telemetry::default();
    t.scan(vec![row("nas", "/a", Kind::File, 1, 50)]);
    t.set_retained(&[key("nas", "/a")], true);
    t.scan(vec![row("nas", "/a", Kind::File, 2, 50)]);
    assert_eq!(t.rows.len(), 1);
    assert!(t.rows[0].retained);
    assert_eq!(t.rows[0].bytes, 2);
}

#[test]
fn rows_sort_by_size_and_filter_by_host_kind_age_and_session() {
    let mut t = Telemetry::default();
    let mut other = row("nas", "/c", Kind::Worktree, 30, 5);
    other.session = Some("s2".into());
    t.scan(vec![
        row("mac", "/a", Kind::Dir, 10, 50),
        row("mac", "/b", Kind::File, 20, 50),
        other,
    ]);
    let all: Vec<_> = t
        .visible(&Filter::default(), NOW)
        .iter()
        .map(|r| r.path.clone())
        .collect();
    assert_eq!(all, ["/c", "/b", "/a"]);
    let host = Filter {
        host: Some("mac".into()),
        ..Filter::default()
    };
    assert_eq!(t.visible(&host, NOW).len(), 2);
    let kind = Filter {
        kind: Some(Kind::Worktree),
        ..Filter::default()
    };
    assert_eq!(t.visible(&kind, NOW).len(), 1);
    let age = Filter {
        min_age_ms: Some(10 * HOUR),
        ..Filter::default()
    };
    assert_eq!(t.visible(&age, NOW).len(), 2);
    let session = Filter {
        session: Some("s2".into()),
        ..Filter::default()
    };
    assert_eq!(t.visible(&session, NOW)[0].path, "/c");
}

#[test]
fn totals_are_per_host() {
    let mut t = Telemetry::default();
    t.scan(vec![
        row("mac", "/a", Kind::Dir, 10, 50),
        row("mac", "/b", Kind::Dir, 20, 50),
        row("nas", "/c", Kind::Dir, 5, 50),
    ]);
    let totals = t.totals();
    assert_eq!(totals["mac"], 30);
    assert_eq!(totals["nas"], 5);
}

#[test]
fn retained_rows_are_never_in_the_plan_or_removed() {
    let mut t = Telemetry::default();
    t.scan(vec![
        row("mac", "/keep", Kind::Dir, 10, 50),
        row("mac", "/drop", Kind::Dir, 20, 50),
    ]);
    t.set_retained(&[key("mac", "/keep")], true);
    let plan = t.dry_run(NOW, false);
    assert_eq!(plan.len(), 1);
    assert_eq!(plan[0].path, "/drop");
    let mut fake = Fake::default();
    assert_eq!(t.delete_pass(&plan, NOW, false, &mut fake), 1);
    assert_eq!(fake.removed, [key("mac", "/drop")]);
    assert_eq!(t.rows.len(), 1);
    assert_eq!(t.rows[0].path, "/keep");
}

#[test]
fn the_dry_run_removes_nothing() {
    let mut t = Telemetry::default();
    t.scan(vec![row("mac", "/drop", Kind::Dir, 20, 50)]);
    let _ = t.dry_run(NOW, false);
    assert_eq!(t.rows.len(), 1);
    assert!(t.log.is_empty());
}

#[test]
fn in_flight_rows_are_flagged_and_skipped_unless_overridden() {
    let mut t = Telemetry::default();
    let mut cwd = row("mac", "/cwd", Kind::Worktree, 1, 50);
    cwd.session_cwd = true;
    let mut used = row("nas", "/vol", Kind::DockerVolume, 1, 50);
    used.container_in_use = true;
    let recent = row("mac", "/recent", Kind::Dir, 1, 1);
    let idle = row("mac", "/idle", Kind::Dir, 1, 50);
    assert!(cwd.in_flight(NOW) && used.in_flight(NOW) && recent.in_flight(NOW));
    assert!(!idle.in_flight(NOW));
    t.scan(vec![cwd, used, recent, idle]);
    let plan = t.dry_run(NOW, false);
    assert_eq!(
        plan.iter().map(|p| p.path.as_str()).collect::<Vec<_>>(),
        ["/idle"]
    );
    assert_eq!(t.dry_run(NOW, true).len(), 4);
}

#[test]
fn a_row_that_became_in_flight_after_the_dry_run_is_not_removed() {
    let mut t = Telemetry::default();
    t.scan(vec![row("mac", "/x", Kind::Dir, 1, 50)]);
    let plan = t.dry_run(NOW, false);
    t.rows[0].session_cwd = true;
    let mut fake = Fake::default();
    assert_eq!(t.delete_pass(&plan, NOW, false, &mut fake), 0);
    assert!(fake.removed.is_empty());
}

#[test]
fn nothing_outside_the_listed_rows_is_ever_removed() {
    let mut t = Telemetry::default();
    t.scan(vec![row("mac", "/w/a", Kind::Dir, 1, 50)]);
    let mut plan = t.dry_run(NOW, false);
    plan.push(busfactory_tui::telemetry::Planned {
        host: "mac".into(),
        path: "/etc".into(),
        bytes: 1,
    });
    plan.push(busfactory_tui::telemetry::Planned {
        host: "nas".into(),
        path: "/w/a".into(),
        bytes: 1,
    });
    let mut fake = Fake::default();
    assert_eq!(t.delete_pass(&plan, NOW, false, &mut fake), 1);
    assert_eq!(fake.removed, [key("mac", "/w/a")]);
}

#[test]
fn unsafe_paths_are_refused_even_when_listed() {
    let mut t = Telemetry::default();
    t.scan(vec![
        row("mac", "/w/../etc", Kind::Dir, 1, 50),
        row("mac", "/", Kind::Dir, 1, 50),
        row("mac", "relative", Kind::Dir, 1, 50),
    ]);
    let plan = t.dry_run(NOW, false);
    assert!(plan.is_empty());
    let mut fake = Fake::default();
    assert_eq!(t.delete_pass(&plan, NOW, false, &mut fake), 0);
}

#[test]
fn every_deletion_is_logged_and_a_failure_stays_with_its_error() {
    let mut t = Telemetry::default();
    t.scan(vec![
        row("mac", "/ok", Kind::Dir, 4, 50),
        row("mac", "/bad", Kind::Dir, 8, 50),
    ]);
    let plan = t.dry_run(NOW, false);
    let mut fake = Fake {
        fail: vec!["/bad".into()],
        ..Fake::default()
    };
    assert_eq!(t.delete_pass(&plan, NOW, false, &mut fake), 1);
    assert_eq!(t.log.len(), 1);
    assert_eq!(
        (
            t.log[0].host.as_str(),
            t.log[0].path.as_str(),
            t.log[0].bytes,
            t.log[0].at_ms
        ),
        ("mac", "/ok", 4, NOW)
    );
    assert_eq!(t.rows.len(), 1);
    assert_eq!(t.rows[0].path, "/bad");
    assert_eq!(t.rows[0].error.as_deref(), Some("busy"));
}

#[test]
fn the_screen_shows_rows_totals_and_flags() {
    let mut t = Telemetry::default();
    let mut live = row("mac", "/w/live", Kind::Worktree, 2_000_000_000, 50);
    live.session_cwd = true;
    let mut kept = row("nas", "/w/kept", Kind::Dir, 1_000_000_000, 50);
    kept.retained = true;
    t.scan(vec![live, kept]);
    let area = Rect::new(0, 0, 100, 12);
    let mut buf = Buffer::empty(area);
    render(&mut buf, area, &t, &Filter::default(), NOW);
    let text: String = (0..area.height)
        .map(|y| {
            (0..area.width)
                .map(|x| buf[(x, y)].symbol().to_owned())
                .collect::<String>()
        })
        .collect::<Vec<_>>()
        .join("\n");
    assert!(text.contains("/w/live") && text.contains("/w/kept"));
    assert!(text.contains("2.0 GB") && text.contains("1.0 GB"));
    assert!(text.contains("in flight"));
    assert!(text.contains("retained"));
    assert!(text.contains("mac") && text.contains("nas"));
}

#[test]
fn the_baseline_survives_a_round_trip_through_text() {
    let mut t = Telemetry::default();
    t.reset_baseline(&[
        row("mac", "/w/old", Kind::Dir, 5, 50),
        row("nas", "/w/also old", Kind::Dir, 5, 50),
    ]);
    let text = t.baseline_text();
    let mut later = Telemetry::default();
    later.set_baseline_text(&text);
    later.scan(vec![
        row("mac", "/w/old", Kind::Dir, 5, 50),
        row("nas", "/w/also old", Kind::Dir, 5, 50),
        row("mac", "/w/new", Kind::Dir, 5, 50),
    ]);
    assert_eq!(later.rows.len(), 1);
    assert_eq!(later.rows[0].path, "/w/new");
}
