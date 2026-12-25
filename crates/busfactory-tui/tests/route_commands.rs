//! G7: `/route list`, `show`, `save` and `run`. The prompt turns each into a `Command`, the
//! terminal loop answers the file ones through `routes::apply`, and the modals draw from the
//! graph. The rig stands in for the loop: it stops what `apply` returns.

mod common;

use std::path::Path;
use std::time::{Duration, SystemTime};

use busfactory_core::state::value::{as_list, as_str, get, map, s};
use busfactory_core::state::ROUTE_DRAFT;
use busfactory_core::route::EXAMPLES;
use busfactory_core::*;
use busfactory_graph::Graph;
use busfactory_testkit::assert_frame;
use busfactory_testkit::tui::poke;
use busfactory_tui::hit::HitId;
use busfactory_tui::routes::{apply, RouteFiles};
use busfactory_tui::Theme;
use common::*;
use crossterm::event::KeyCode as K;

const AT: u64 = 1_700_000_000;
const REVIEW: &str = EXAMPLES[2].1;

fn rig_in(root: &Path) -> (Rig, RouteFiles) {
    let mut app = session();
    with_drivers(&mut app, &["explore", "plan", "sleuth"]);
    let files = RouteFiles {
        dirs: route::dirs(&root.join("project"), Some(&root.join("config"))),
        cap: 32_768,
        redactor: Redactor::default(),
    };
    (Rig::new(app, (100, 40), Theme::recording()), files)
}

fn draft(r: &mut Rig, toml: &str) {
    poke(
        &mut r.app,
        ROUTE_DRAFT,
        map([("toml", s(toml)), ("summary", s("valid"))]),
    );
}

/// What the loop does with the messages a key press produced.
fn answer(r: &mut Rig, files: &RouteFiles, msgs: &[Msg]) {
    for m in msgs {
        if let Msg::Command(Command::RouteFile(op)) = m {
            for a in apply(
                op,
                &r.app,
                files,
                SystemTime::UNIX_EPOCH + Duration::from_secs(AT),
            ) {
                r.app.stop(a).unwrap();
            }
        }
    }
    r.settle();
}

fn line(r: &mut Rig, files: &RouteFiles, text: &str) {
    r.type_text(text);
    let msgs = r.key(K::Enter);
    answer(r, files, &msgs);
}

fn log_has(r: &Rig, needle: &str) -> bool {
    r.text().contains(needle)
}

#[test]
fn save_writes_a_valid_file_with_the_two_header_lines() {
    let root = tempfile::tempdir().unwrap();
    let (mut r, files) = rig_in(root.path());
    draft(&mut r, REVIEW);
    line(&mut r, &files, "/route save review");
    let path = root
        .path()
        .join("project/.busfactory/routes/review.toml");
    let saved = std::fs::read_to_string(&path).unwrap();
    let mut lines = saved.lines();
    assert_eq!(
        lines.next(),
        Some("# schema: busfactory://schema/route v1")
    );
    assert_eq!(
        lines.next(),
        Some("# written through busfactory, 2023-11-14T22:13:20.000Z")
    );
    assert!(route::Route::parse("review", &saved).is_ok());
    // The list the prompt's shorthands read now has it, so `/review` is a command.
    let rows = r
        .app
        .graph
        .read_key("model:routes")
        .map(as_list)
        .unwrap_or(&[])
        .to_vec();
    assert_eq!(rows.len(), 1);
    assert_eq!(get(&rows[0], "name").and_then(as_str), Some("review"));
    r.type_text("/review the diff");
    let sent = r.key(K::Enter);
    assert!(
        names(&sent)
            .iter()
            .any(|m| m.contains("Route { name: \"review\"")),
        "{sent:?}"
    );
    // `--user` goes to the user's directory.
    line(&mut r, &files, "/route save mine --user");
    assert!(root.path().join("config/routes/mine.toml").exists());
}

#[test]
fn save_refuses_errors_and_existing_names_and_bad_names_before_touching_disk() {
    let root = tempfile::tempdir().unwrap();
    let (mut r, files) = rig_in(root.path());
    // No draft: a notice in the log, nothing on disk.
    line(&mut r, &files, "/route save review");
    assert!(!root.path().join("project").exists());
    assert!(log_has(&r, "no drafted route"));
    // A draft naming a driver that does not exist is shown with its stop, and not written.
    draft(
        &mut r,
        &REVIEW.replace("driver = \"plan\"", "driver = \"ghost\""),
    );
    line(&mut r, &files, "/route save review");
    assert!(!root.path().join("project").exists());
    assert_eq!(modal(&r).as_deref(), Some("route_show"));
    assert!(log_has(&r, "stop 2"), "{}", r.text());
    assert!(log_has(&r, "ghost"));
    r.key(K::Esc);
    // An existing name is refused without --force, replaced with it.
    draft(&mut r, REVIEW);
    line(&mut r, &files, "/route save review");
    let path = root
        .path()
        .join("project/.busfactory/routes/review.toml");
    std::fs::write(&path, "# mine\nname = \"review\"\n").unwrap();
    line(&mut r, &files, "/route save review");
    assert_eq!(
        std::fs::read_to_string(&path).unwrap(),
        "# mine\nname = \"review\"\n"
    );
    line(&mut r, &files, "/route save review --force");
    assert!(std::fs::read_to_string(&path)
        .unwrap()
        .starts_with("# schema: busfactory://schema/route v1\n"));
    // A bad name is a notice on the prompt and never reaches the loop.
    let before = std::fs::read_dir(path.parent().unwrap()).unwrap().count();
    r.type_text("/route save ../escape");
    let msgs = r.key(K::Enter);
    assert!(
        msgs.iter()
            .all(|m| !matches!(m, Msg::Command(Command::RouteFile(_)))),
        "{msgs:?}"
    );
    assert!(r
        .ui
        .prompt
        .notice
        .as_deref()
        .is_some_and(|n| n.contains("not a route name")));
    assert_eq!(
        std::fs::read_dir(path.parent().unwrap()).unwrap().count(),
        before
    );
    assert!(!root.path().join("project/.busfactory/escape.toml").exists());
}

#[test]
fn list_and_show_render_and_enter_fills_the_prompt() {
    let root = tempfile::tempdir().unwrap();
    let (mut r, files) = rig_in(root.path());
    let dir = root.path().join("project/.busfactory/routes");
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(dir.join("review.toml"), REVIEW).unwrap();
    std::fs::write(dir.join("broken.toml"), "name = [").unwrap();
    line(&mut r, &files, "/route list");
    assert_eq!(modal(&r).as_deref(), Some("routes"));
    assert_frame!(r.frame(), "route_list");
    // Rows are sorted by name: broken, review. Enter on the broken one says so and stays.
    r.key(K::Enter);
    assert_eq!(modal(&r).as_deref(), Some("routes"));
    r.key(K::Down);
    r.key(K::Enter);
    assert_eq!(modal(&r), None);
    assert_eq!(r.ui.prompt.text, "/route run review ");
    // `line` types, so the filled prompt has to be cleared first.
    r.ui.prompt.set("");
    line(&mut r, &files, "/route show review");
    assert_eq!(modal(&r).as_deref(), Some("route_show"));
    assert!(r.text().contains("valid, 2 stops"));
    assert_frame!(r.frame(), "route_show");
}

#[test]
fn a_row_can_be_clicked_through_to_run() {
    let root = tempfile::tempdir().unwrap();
    let (mut r, files) = rig_in(root.path());
    let dir = root.path().join("project/.busfactory/routes");
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(dir.join("review.toml"), REVIEW).unwrap();
    line(&mut r, &files, "/route list");
    r.click(HitId::Button("route_run"));
    assert_eq!(r.ui.prompt.text, "/route run review ");
}

#[test]
fn run_is_the_existing_route_command() {
    let root = tempfile::tempdir().unwrap();
    let (mut r, _) = rig_in(root.path());
    r.type_text("/route run review the diff");
    let a = names(&r.key(K::Enter));
    r.type_text("/route review the diff");
    let b = names(&r.key(K::Enter));
    assert_eq!(a, b);
    assert!(a
        .iter()
        .any(|m| m.contains("Route { name: \"review\", input: \"the diff\" }")));
}

/// #271: the list is read again on every `/route list`, so a bundle copied in mid-session
/// shows up without a restart, with the bundle it came from on its row and in `show`.
#[test]
fn a_bundle_copied_in_mid_session_shows_on_the_next_list_with_its_source() {
    let root = tempfile::tempdir().unwrap();
    let (mut r, files) = rig_in(root.path());
    line(&mut r, &files, "/route list");
    assert!(!r.text().contains("kit.busfactory"));
    r.key(K::Esc);
    let user = root.path().join("config/routes");
    std::fs::create_dir_all(&user).unwrap();
    let bytes = route::bundle::pack(
        "kit",
        "",
        &[("review".to_owned(), REVIEW.to_owned())],
        &[],
        None,
        &Redactor::default(),
    )
    .unwrap();
    std::fs::write(user.join("kit.busfactory"), bytes).unwrap();
    line(&mut r, &files, "/route list");
    assert_eq!(modal(&r).as_deref(), Some("routes"));
    let text = r.text();
    assert!(text.contains("review"), "{text}");
    assert!(text.contains("kit.busfactory"), "{text}");
    r.key(K::Esc);
    r.ui.prompt.set("");
    line(&mut r, &files, "/route show review");
    assert!(
        r.text().contains("user bundle kit.busfactory"),
        "{}",
        r.text()
    );
}

/// Review of #277: a route's text reaches the dashboard with no escape sequence in it.
#[test]
fn list_and_show_never_draw_an_escape_sequence_from_a_route() {
    let root = tempfile::tempdir().unwrap();
    let (mut r, files) = rig_in(root.path());
    let dir = root.path().join("project/.busfactory/routes");
    std::fs::create_dir_all(&dir).unwrap();
    let flow = "description = \"ok\\u001b]0;pwned\\u0007\\u001b[2J\"\n[[stop]]\nagent = \"explore\"\nprompt = \"look\\u001b[31m at {{input}}\"\n";
    std::fs::write(dir.join("esc.toml"), flow).unwrap();
    line(&mut r, &files, "/route list");
    let rows = r
        .app
        .graph
        .read_key(busfactory_core::state::ROUTES)
        .map(|v| format!("{v:?}"))
        .unwrap_or_default();
    assert!(
        !rows.contains("\\u{1b}") && !rows.contains('\u{1b}'),
        "{rows}"
    );
    r.key(K::Esc);
    r.ui.prompt.set("");
    line(&mut r, &files, "/route show esc");
    let shown = r
        .app
        .graph
        .read_key(busfactory_core::state::ROUTE_SHOWN)
        .map(|v| format!("{v:?}"))
        .unwrap_or_default();
    assert!(
        !shown.contains("\\u{1b}") && !shown.contains('\u{1b}'),
        "{shown}"
    );
}

#[test]
fn a_parse_error_that_echoes_an_escape_never_reaches_the_dashboard_rows() {
    let root = tempfile::tempdir().unwrap();
    let (mut r, files) = rig_in(root.path());
    let dir = root.path().join("project/.busfactory/routes");
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(dir.join("bad.toml"), "x = \u{1b}[2J\u{1b}]0;pwned\u{7}\n").unwrap();
    line(&mut r, &files, "/route list");
    let rows = r
        .app
        .graph
        .read_key(busfactory_core::state::ROUTES)
        .map(|v| format!("{v:?}"))
        .unwrap_or_default();
    assert!(rows.contains("bad"), "{rows}");
    assert!(
        !rows.contains("\\u{1b}") && !rows.contains('\u{1b}') && !rows.contains("\\u{7}"),
        "{rows}"
    );
}
