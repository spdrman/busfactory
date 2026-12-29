mod common;

use std::fs;

use busfactory_rigyard_cli::tui::{contrast, draw, text, Theme};
use busfactory_rigyard_cli::view::*;
use common::*;

fn job(
    n: u8,
    state: &str,
    reason: Option<(&str, &str)>,
    project: &str,
    command: &[&str],
) -> JobView {
    JobView {
        job_id: format!("019a0000-0000-7000-8000-00000000000{n}"),
        state: state.into(),
        reason_code: reason.map(|r| r.0.into()),
        reason: reason.map(|r| r.1.into()),
        project: project.into(),
        principal: "rom".into(),
        client: Some("claude-code".into()),
        command: command.iter().map(|s| s.to_string()).collect(),
        cwd: "/work".into(),
        priority: "normal".into(),
        cpus: "2 CPUs".into(),
        memory: "4 GiB".into(),
        attempts: u32::from(state != "queued"),
        ..JobView::default()
    }
}

fn fixture() -> Overview {
    let mut refused = job(
        0,
        "refused",
        None,
        "webapp",
        &["cargo", "test", "--release"],
    );
    refused.refusals = vec!["host 4f1c: needs 64 GiB, the host allows 7 GiB after headroom".into()];
    let mut held = job(
        2,
        "unknown",
        None,
        "busfactory",
        &["cargo", "nextest", "run"],
    );
    held.detail = Some("the end of the job is not proven".into());
    let mut done = job(1, "succeeded", None, "busfactory", &["pytest", "-q"]);
    done.exit_code = Some(0);
    Overview {
        tick: 1000,
        counts: Counts {
            queued: 2,
            running: 1,
            held: 1,
            settled: 2,
        },
        jobs: vec![
            job(
                5,
                "queued",
                Some(("slots_full", "waiting for a slot, 1 of 1 in use")),
                "busfactory",
                &["cargo", "test", "-p", "busfactory-rigyard-cli"],
            ),
            job(
                4,
                "queued",
                Some((
                    "memory_busy",
                    "waiting for 6 GiB, 2 GiB free after headroom",
                )),
                "webapp",
                &["pnpm", "build"],
            ),
            job(
                3,
                "running",
                None,
                "busfactory",
                &["cargo", "build", "--release"],
            ),
            held,
            done,
            refused,
        ],
        hosts: vec![HostRow {
            host_id: "4f1c9a2e7b0d".into(),
            aliases: vec!["local".into()],
            cpus_total: "4 CPUs".into(),
            cpus_free: "1 CPU".into(),
            memory_total: "8 GiB".into(),
            memory_free: "2 GiB".into(),
            slots_in_use: 1,
            slots_limit: 1,
            blocked_code: None,
            blocked: None,
            reservations: vec![ReservationRow {
                job_id: "019a0000-0000-7000-8000-000000000003".into(),
                project: "busfactory".into(),
                cpus: "2 CPUs".into(),
                memory: "4 GiB".into(),
            }],
        }],
    }
}

fn check(name: &str, actual: &str) {
    let path = format!("{}/tests/snapshots/{name}.txt", env!("CARGO_MANIFEST_DIR"));
    match fs::read_to_string(&path) {
        Ok(want) if want == actual => {}
        _ => panic!(
            "snapshot {name} is missing or differs\n----- actual -----\n{actual}----- end -----"
        ),
    }
}

fn screen(view: &Overview, theme: Theme, w: u16, h: u16, selected: usize) -> String {
    text(&draw(view, theme, w, h, selected))
}

#[test]
fn snapshot_at_80x24_865() {
    let out = screen(&fixture(), Theme::Dark, 80, 24, 0);
    assert_eq!(out.lines().count(), 24);
    check("queue_80x24", &out);
}

#[test]
fn snapshot_at_120x40_865() {
    let out = screen(&fixture(), Theme::Dark, 120, 40, 0);
    assert_eq!(out.lines().count(), 40);
    check("queue_120x40", &out);
}

#[test]
fn snapshot_with_the_second_row_selected_865() {
    check(
        "queue_80x24_selected",
        &screen(&fixture(), Theme::Light, 80, 24, 1),
    );
}

#[test]
fn snapshot_of_an_empty_queue_865() {
    let empty = Overview {
        tick: 1000,
        ..Overview::default()
    };
    check("empty_80x24", &screen(&empty, Theme::Dark, 80, 24, 0));
}

#[test]
fn the_reason_for_each_wait_and_each_reservation_are_on_screen_at_both_sizes_865() {
    for (w, h) in [(80, 24), (120, 40)] {
        let out = screen(&fixture(), Theme::Dark, w, h, 0);
        assert!(
            out.contains("waiting for a slot, 1 of 1 in use"),
            "{w}x{h}\n{out}"
        );
        assert!(out.contains("waiting for 6 GiB"), "{w}x{h}\n{out}");
        assert!(
            out.contains("00000005") && out.contains("00000003"),
            "{w}x{h}\n{out}"
        );
        assert!(out.contains("local"), "{w}x{h}\n{out}");
        assert!(out.contains("1 of 1 slots"), "{w}x{h}\n{out}");
        assert!(out.contains("4 GiB"), "{w}x{h}\n{out}");
        for line in out.lines() {
            assert!(line.chars().count() <= usize::from(w), "{line:?}");
        }
    }
}

#[test]
fn the_selected_row_moves_and_never_runs_off_the_list_865() {
    let first = screen(&fixture(), Theme::Dark, 80, 24, 0);
    let third = screen(&fixture(), Theme::Dark, 80, 24, 2);
    let far = screen(&fixture(), Theme::Dark, 80, 24, 99);
    assert_ne!(first, third);
    assert_eq!(far.lines().count(), 24);
    assert_eq!(first.matches("> ").count(), 1);
    assert_eq!(far.matches("> ").count(), 1);
}

#[test]
fn palette_pairs_meet_wcag_aa_in_both_themes_865() {
    for (theme, label) in [(Theme::Dark, "dark"), (Theme::Light, "light")] {
        let p = theme.palette();
        let text_pairs = [
            ("text", p.fg, p.bg),
            ("muted", p.muted, p.bg),
            ("ok", p.ok, p.bg),
            ("warn", p.warn, p.bg),
            ("bad", p.bad, p.bg),
            ("selected", p.select_fg, p.select_bg),
        ];
        for (name, fg, bg) in text_pairs {
            let ratio = contrast(fg, bg);
            println!("CONTRAST {label} {name} {ratio:.2}");
            assert!(ratio >= 4.5, "{label} {name} {ratio:.2}");
        }
        let ratio = contrast(p.border, p.bg);
        println!("CONTRAST {label} border {ratio:.2}");
        assert!(ratio >= 3.0, "{label} border {ratio:.2}");
    }
}

#[test]
fn every_drawn_cell_meets_wcag_aa_in_both_themes_and_sizes_865() {
    use ratatui::style::Color;
    for (theme, label) in [(Theme::Dark, "dark"), (Theme::Light, "light")] {
        for (w, h) in [(80, 24), (120, 40)] {
            let buffer = draw(&fixture(), theme, w, h, 1);
            let (mut min_text, mut min_ui) = (f64::MAX, f64::MAX);
            let (mut text_cells, mut ui_cells) = (0, 0);
            for cell in buffer.content() {
                let symbol = cell.symbol();
                if symbol.trim().is_empty() {
                    continue;
                }
                let (Color::Rgb(fr, fg, fb), Color::Rgb(br, bg, bb)) = (cell.fg, cell.bg) else {
                    panic!(
                        "{label} {w}x{h}: {symbol:?} has a colour that is not fixed: {:?} on {:?}",
                        cell.fg, cell.bg
                    );
                };
                let ratio = contrast([fr, fg, fb], [br, bg, bb]);
                let ui = symbol
                    .chars()
                    .all(|c| ('\u{2500}'..='\u{257f}').contains(&c));
                if ui {
                    ui_cells += 1;
                    min_ui = min_ui.min(ratio);
                } else {
                    text_cells += 1;
                    min_text = min_text.min(ratio);
                }
            }
            println!("MIN_TEXT {label} {w}x{h} {min_text:.2} over {text_cells} cells");
            println!("MIN_UI {label} {w}x{h} {min_ui:.2} over {ui_cells} cells");
            assert!(text_cells > 200, "{label} {w}x{h}: {text_cells} text cells");
            assert!(ui_cells > 20, "{label} {w}x{h}: {ui_cells} border cells");
            assert!(min_text >= 4.5, "{label} {w}x{h}: {min_text:.2}");
            assert!(min_ui >= 3.0, "{label} {w}x{h}: {min_ui:.2}");
        }
    }
}

#[test]
fn contrast_follows_the_wcag_formula_865() {
    assert!((contrast([0, 0, 0], [255, 255, 255]) - 21.0).abs() < 1e-9);
    assert!((contrast([255, 255, 255], [255, 255, 255]) - 1.0).abs() < 1e-9);
    assert!((contrast([119, 119, 119], [255, 255, 255]) - 4.48).abs() < 0.01);
    assert_eq!(
        contrast([10, 80, 200], [250, 250, 250]),
        contrast([250, 250, 250], [10, 80, 200])
    );
}

#[test]
fn the_tui_command_prints_the_same_screen_as_text_for_the_real_state_865() {
    let rig = Rig::new();
    rig.slots(1);
    let held = rig.submit(&[], &["sleep", "30"]);
    rig.until(&held, "running");
    let waiting = rig.submit(&["--no-driver", "--project", "webapp"], &["pnpm", "build"]);
    let out = rig.run(&["tui", "--once", "--size", "80x24"]);
    assert_eq!(code_of(&out), 0, "{}", dump(&out));
    let text = String::from_utf8(out.stdout).unwrap();
    assert_eq!(text.lines().count(), 24, "{text}");
    assert!(text.lines().all(|l| l.chars().count() <= 80), "{text}");
    assert!(text.contains(&held[held.len() - 8..]), "{text}");
    assert!(text.contains(&waiting[waiting.len() - 8..]), "{text}");
    assert!(text.contains("waiting for a slot, 1 of 1 in use"), "{text}");
    assert!(text.contains("1 of 1 slots"), "{text}");
    let bad = rig.run(&["tui", "--once", "--size", "huge"]);
    assert_eq!(code_of(&bad), 220, "{}", dump(&bad));
}
