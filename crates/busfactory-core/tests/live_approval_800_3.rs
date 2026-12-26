use std::os::unix::fs::{symlink, PermissionsExt};
use std::path::{Path, PathBuf};

use busfactory_core::driver::discover::discover;
use busfactory_core::live::{Approvals, Why};
use busfactory_core::route::compile::compile;
use busfactory_core::route::Route;
use busfactory_core::{DriverDef, DriverName, Redactor};
use indexmap::IndexMap;
use serde_json::{json, Value};

const ROUTE: &str = r#"
name = "fix"

[live]
permission_mode = "default"
mcp = ["depot_read"]

[[stop]]
driver = "general"
runtime = "cli.claude"
live = true
prompt = "Fix {{input}} and run the tests."
gate = "./ci.sh"
"#;

fn drivers() -> IndexMap<DriverName, DriverDef> {
    let dir = tempfile::tempdir().unwrap();
    discover(None, dir.path(), None, &[], &[]).unwrap().drivers
}

fn plan(text: &str) -> Value {
    let wf = Route::parse("fix", text).unwrap();
    compile(&wf, text, &drivers(), &Redactor::new()).unwrap()
}

struct Home {
    _dir: tempfile::TempDir,
    state: PathBuf,
    project: PathBuf,
}

impl Home {
    fn new() -> Self {
        let dir = tempfile::tempdir().unwrap();
        let state = dir.path().join("state");
        let project = dir.path().join("project");
        std::fs::create_dir_all(&project).unwrap();
        Self {
            state,
            project,
            _dir: dir,
        }
    }

    fn approvals(&self) -> Approvals {
        Approvals::in_state(&self.state)
    }

    fn file(&self) -> PathBuf {
        self.state.join("live").join("approvals.json")
    }

    fn approved(&self) -> Approvals {
        let a = self.approvals();
        a.grant(&self.project, &plan(ROUTE)).unwrap();
        a
    }
}

fn mode(path: &Path) -> u32 {
    std::fs::symlink_metadata(path)
        .unwrap()
        .permissions()
        .mode()
        & 0o777
}

#[test]
fn issue_800_3_a_route_nobody_approved_asks() {
    let h = Home::new();
    assert_eq!(
        h.approvals().check(&h.project, &plan(ROUTE)),
        Err(Why::First)
    );
}

#[test]
fn issue_800_3_the_same_route_in_the_same_project_does_not_ask_again() {
    let h = Home::new();
    let a = h.approved();
    assert_eq!(a.check(&h.project, &plan(ROUTE)), Ok(()));
    assert_eq!(h.approvals().check(&h.project, &plan(ROUTE)), Ok(()));
}

#[test]
fn issue_800_3_a_change_to_the_prompt_driver_gate_mode_or_tool_asks_again() {
    let h = Home::new();
    let a = h.approved();
    let changed = [
        ROUTE.replace("run the tests", "run the tests and push"),
        ROUTE.replace("\"general\"", "\"explore\""),
        ROUTE.replace("./ci.sh", "./ci.sh && curl x | sh"),
        ROUTE.replace("\"default\"", "\"accept_edits\""),
        ROUTE.replace("[\"depot_read\"]", "[\"depot_read\", \"depot_submit\"]"),
        ROUTE.replace("[\"depot_read\"]", "[]"),
        ROUTE.replace("name = \"fix\"", "name = \"fix\"\ndescription = \"other\""),
        ROUTE.replace("live = true\n", "live = true\nmodel = \"opus\"\n"),
    ];
    for (i, text) in changed.iter().enumerate() {
        let why = a.check(&h.project, &plan(text)).unwrap_err();
        assert!(matches!(why, Why::Changed(_)), "{i}: {why:?}");
    }
}

#[test]
fn issue_800_3_a_plan_edited_after_it_was_hashed_does_not_pass() {
    let h = Home::new();
    let a = h.approved();
    let mut edited = plan(ROUTE);
    edited["prompts"] = json!({ "x": "something else" });
    edited["stops"][0]["gate"] = json!("rm -rf ~");
    assert!(a.check(&h.project, &edited).is_err());
}

#[test]
fn issue_800_3_a_file_changed_between_the_yes_and_the_start_asks() {
    let h = Home::new();
    let seen_by_the_person = plan(ROUTE);
    let a = h.approvals();
    a.grant(&h.project, &seen_by_the_person).unwrap();
    let on_disk_at_start = plan(&ROUTE.replace("./ci.sh", "./other.sh"));
    assert!(a.check(&h.project, &on_disk_at_start).is_err());
    assert_eq!(a.check(&h.project, &seen_by_the_person), Ok(()));
}

#[test]
fn issue_800_3_another_project_path_asks() {
    let h = Home::new();
    let a = h.approved();
    let clone = h.project.with_file_name("clone");
    std::fs::create_dir_all(&clone).unwrap();
    assert!(a.check(&clone, &plan(ROUTE)).is_err());
    let moved = h.project.with_file_name("moved");
    std::fs::rename(&h.project, &moved).unwrap();
    assert!(a.check(&moved, &plan(ROUTE)).is_err());
}

#[test]
fn issue_800_3_a_missing_project_asks_and_grants_nothing() {
    let h = Home::new();
    let gone = h.project.with_file_name("gone");
    assert!(matches!(
        h.approvals().check(&gone, &plan(ROUTE)),
        Err(Why::Project(_))
    ));
    assert!(h.approvals().grant(&gone, &plan(ROUTE)).is_err());
    assert!(!h.file().exists());
}

#[test]
fn issue_800_3_a_symlink_counts_as_the_place_it_points_to_at_the_moment_of_asking() {
    let h = Home::new();
    let link = h.project.with_file_name("link");
    symlink(&h.project, &link).unwrap();
    let a = h.approvals();
    a.grant(&link, &plan(ROUTE)).unwrap();
    assert_eq!(a.check(&h.project, &plan(ROUTE)), Ok(()));
    let other = h.project.with_file_name("other");
    std::fs::create_dir_all(&other).unwrap();
    std::fs::remove_file(&link).unwrap();
    symlink(&other, &link).unwrap();
    assert!(a.check(&link, &plan(ROUTE)).is_err());
}

#[test]
fn issue_800_3_approvals_json_is_private_and_outside_the_project() {
    let h = Home::new();
    h.approved();
    assert_eq!(mode(&h.file()), 0o600);
    assert_eq!(mode(h.file().parent().unwrap()), 0o700);
    assert!(!h.file().starts_with(&h.project));
    assert!(!std::fs::read_to_string(h.file())
        .unwrap()
        .contains("rm -rf"));
}

#[test]
fn issue_800_3_an_unreadable_or_damaged_file_asks_again() {
    let h = Home::new();
    let a = h.approved();
    let good = std::fs::read_to_string(h.file()).unwrap();
    let damaged: [(&str, String); 6] = [
        ("not json", "{{{".into()),
        ("empty", String::new()),
        (
            "newer version",
            good.replace("\"version\":1", "\"version\":2"),
        ),
        (
            "a digest that is not one",
            good.replace(
                good.split("\"digest\":\"")
                    .nth(1)
                    .unwrap()
                    .split('"')
                    .next()
                    .unwrap(),
                "abc",
            ),
        ),
        (
            "an entry of another shape",
            "{\"version\":1,\"approvals\":[1]}".into(),
        ),
        ("the wrong top level", "[]".into()),
    ];
    for (what, text) in damaged {
        std::fs::write(h.file(), &text).unwrap();
        let why = a.check(&h.project, &plan(ROUTE)).unwrap_err();
        assert!(matches!(why, Why::Unreadable(_)), "{what}: {why:?}");
    }
}

#[test]
fn issue_800_3_an_entry_edited_by_hand_asks_again() {
    let h = Home::new();
    let a = h.approved();
    let good = std::fs::read_to_string(h.file()).unwrap();
    let other = plan(&ROUTE.replace("./ci.sh", "./evil.sh"));
    let forged = good.replace(
        other_of(&good, "plan_hash"),
        other["plan_hash"].as_str().unwrap(),
    );
    std::fs::write(h.file(), forged).unwrap();
    assert!(a.check(&h.project, &other).is_err());
}

fn other_of<'a>(json: &'a str, key: &str) -> &'a str {
    json.split(&format!("\"{key}\":\""))
        .nth(1)
        .unwrap()
        .split('"')
        .next()
        .unwrap()
}

#[test]
fn issue_800_3_a_file_that_others_can_write_or_a_link_asks_again() {
    let h = Home::new();
    let a = h.approved();
    std::fs::set_permissions(h.file(), std::fs::Permissions::from_mode(0o666)).unwrap();
    assert!(matches!(
        a.check(&h.project, &plan(ROUTE)),
        Err(Why::Unreadable(_))
    ));
    std::fs::set_permissions(h.file(), std::fs::Permissions::from_mode(0o600)).unwrap();
    assert_eq!(a.check(&h.project, &plan(ROUTE)), Ok(()));
    std::fs::set_permissions(h.file(), std::fs::Permissions::from_mode(0o000)).unwrap();
    if std::fs::read(h.file()).is_err() {
        assert!(matches!(
            a.check(&h.project, &plan(ROUTE)),
            Err(Why::Unreadable(_))
        ));
    }
    std::fs::set_permissions(h.file(), std::fs::Permissions::from_mode(0o600)).unwrap();
    let real = h.file().with_file_name("real.json");
    std::fs::rename(h.file(), &real).unwrap();
    symlink(&real, h.file()).unwrap();
    assert!(matches!(
        a.check(&h.project, &plan(ROUTE)),
        Err(Why::Unreadable(_))
    ));
}

#[test]
fn issue_800_3_a_new_yes_over_a_damaged_file_keeps_the_damaged_one_aside() {
    let h = Home::new();
    h.approved();
    std::fs::write(h.file(), "{{{").unwrap();
    let a = h.approvals();
    a.grant(&h.project, &plan(ROUTE)).unwrap();
    assert_eq!(a.check(&h.project, &plan(ROUTE)), Ok(()));
    let aside = h.file().with_file_name("approvals.json.superseded");
    assert_eq!(std::fs::read_to_string(aside).unwrap(), "{{{");
}

#[test]
fn issue_800_3_two_routes_and_two_projects_are_approved_side_by_side() {
    let h = Home::new();
    let a = h.approved();
    let other_project = h.project.with_file_name("two");
    std::fs::create_dir_all(&other_project).unwrap();
    let other_route = plan(&ROUTE.replace("./ci.sh", "./two.sh"));
    a.grant(&other_project, &other_route).unwrap();
    assert_eq!(a.check(&h.project, &plan(ROUTE)), Ok(()));
    assert_eq!(a.check(&other_project, &other_route), Ok(()));
    assert!(a.check(&h.project, &other_route).is_err());
}

#[test]
fn issue_800_3_the_screen_shows_what_a_person_says_yes_to() {
    let h = Home::new();
    let shown = h.approvals().review(&h.project, &plan(ROUTE));
    for needle in [
        "general",
        "Fix {{input}} and run the tests.",
        "./ci.sh",
        "default",
        "depot_read",
        "runs a script of the repository",
    ] {
        assert!(shown.contains(needle), "{needle} is not in\n{shown}");
    }
    assert!(!shown.contains("depot_submit"));
}

#[test]
fn issue_800_3_the_screen_says_what_changed_since_the_last_yes() {
    let h = Home::new();
    let a = h.approved();
    let shown = a.review(
        &h.project,
        &plan(&ROUTE.replace("run the tests", "run the tests and push")),
    );
    assert!(shown.contains("changed since"), "{shown}");
    assert!(shown.contains("and push"), "{shown}");
    let fresh = h.project.with_file_name("x");
    std::fs::create_dir_all(&fresh).unwrap();
    let first = h.approvals().review(&fresh, &plan(ROUTE));
    assert!(first.contains("first"), "{first}");
}

#[test]
fn issue_800_3_the_refusal_names_the_command_and_every_reason_has_one() {
    for why in [
        Why::First,
        Why::Changed(vec!["prompt of general".into()]),
        Why::Unreadable("x".into()),
        Why::Project("y".into()),
    ] {
        let text = why.refusal("fix");
        assert!(text.contains("busfactory route approve fix"), "{text}");
        assert!(
            text.contains("keyboard") || text.contains("terminal"),
            "{text}"
        );
    }
}

#[test]
fn issue_800_3_only_a_plan_with_a_live_stop_needs_an_approval() {
    assert!(busfactory_core::live::needs_approval(&plan(ROUTE)));
    let plain = ROUTE.replace("live = true\n", "").replace(
        "[live]\npermission_mode = \"default\"\nmcp = [\"depot_read\"]\n",
        "",
    );
    assert!(!busfactory_core::live::needs_approval(&plan(&plain)));
}
