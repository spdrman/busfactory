//! H1.1 (#388): `busfactory skill list|show|validate|import` and what `driver validate` says about skills.

mod common;

use std::fs;
use std::path::Path;

use busfactory_testkit::xdg_temp;
use common::{busfactory, stderr};
use serde_json::Value;

fn stdout(out: &std::process::Output) -> String {
    String::from_utf8_lossy(&out.stdout).into_owned()
}

fn skill(root: &Path, name: &str, description: &str, body: &str) {
    let dir = root.join(name);
    fs::create_dir_all(&dir).unwrap();
    fs::write(
        dir.join("SKILL.md"),
        format!("---\nname: {name}\ndescription: {description}\n---\n{body}\n"),
    )
    .unwrap();
}

/// A project at `home/proj` and the user skills directory under the home.
fn setup(home: &Path) -> (std::path::PathBuf, std::path::PathBuf) {
    let project = home.join("proj/.busfactory/skills");
    let user = home.join(".config/busfactory/skills");
    fs::create_dir_all(&project).unwrap();
    fs::create_dir_all(&user).unwrap();
    (project, user)
}

#[test]
fn list_shows_the_winning_path_and_what_it_shadows() {
    let home = xdg_temp();
    let (project, user) = setup(home.path());
    skill(&project, "lint", "Project lint", "p");
    skill(&user, "lint", "User lint", "u");
    skill(&user, "notes", "Take notes", "n");
    let out = busfactory(home.path(), &["skill", "list", "--json"]);
    assert_eq!(out.status.code(), Some(0), "{}", stderr(&out));
    let rows: Value = serde_json::from_str(&stdout(&out)).unwrap();
    let rows = rows.as_array().unwrap();
    assert_eq!(rows.len(), 2);
    assert_eq!(rows[0]["name"], "lint");
    assert_eq!(rows[0]["scope"], "project");
    assert!(rows[0]["path"]
        .as_str()
        .unwrap()
        .ends_with("proj/.busfactory/skills/lint/SKILL.md"));
    assert_eq!(rows[0]["shadowed"].as_array().unwrap().len(), 1);
    assert_eq!(rows[1]["scope"], "user");
    let text = stdout(&busfactory(home.path(), &["skill", "list"]));
    assert!(
        text.contains("lint\tproject\t") && text.contains("shadows"),
        "{text}"
    );
}

#[test]
fn show_prints_the_body_and_an_unknown_name_is_a_usage_error() {
    let home = xdg_temp();
    let (project, _) = setup(home.path());
    skill(&project, "deploy", "Ship it", "Run the deploy script.");
    let out = busfactory(home.path(), &["skill", "show", "deploy"]);
    assert_eq!(stdout(&out).trim(), "Run the deploy script.");
    let missing = busfactory(home.path(), &["skill", "show", "nope"]);
    assert_ne!(missing.status.code(), Some(0));
    assert!(
        stderr(&missing).contains("no skill named nope"),
        "{}",
        stderr(&missing)
    );
}

#[test]
fn validate_fails_on_a_duplicate_across_scopes_and_passes_on_a_clean_set() {
    let home = xdg_temp();
    let (project, user) = setup(home.path());
    skill(&project, "lint", "Project lint", "p");
    let clean = busfactory(home.path(), &["skill", "validate"]);
    assert_eq!(
        clean.status.code(),
        Some(0),
        "{}{}",
        stdout(&clean),
        stderr(&clean)
    );
    skill(&user, "lint", "User lint", "u");
    let out = busfactory(home.path(), &["skill", "validate", "--json"]);
    assert_eq!(out.status.code(), Some(12));
    let report: Value = serde_json::from_str(&stdout(&out)).unwrap();
    assert_eq!(report["ok"], false);
    assert!(report["errors"][0]["message"]
        .as_str()
        .unwrap()
        .contains("duplicate skill name"));
}

#[test]
fn driver_validate_fails_on_an_unresolved_skill_and_on_a_duplicate() {
    let home = xdg_temp();
    let (project, user) = setup(home.path());
    skill(&project, "present", "Here", "b");
    let drivers = home.path().join("proj/.busfactory/drivers");
    fs::create_dir_all(&drivers).unwrap();
    fs::write(
        drivers.join("a.md"),
        "---\nname: a\ndescription: d\nmodel: inherit\nskills: [present, mispelled]\n---\nDo it.\n",
    )
    .unwrap();
    let out = busfactory(home.path(), &["driver", "validate", "--json"]);
    assert_eq!(out.status.code(), Some(12), "{}", stdout(&out));
    let text = stdout(&out);
    assert!(
        text.contains("mispelled") && text.contains("not found"),
        "{text}"
    );
    assert!(
        !text.contains("\"present\""),
        "a skill that resolves is not reported: {text}"
    );

    fs::write(
        drivers.join("a.md"),
        "---\nname: a\ndescription: d\nmodel: inherit\nskills: [present]\n---\nDo it.\n",
    )
    .unwrap();
    assert_eq!(
        busfactory(home.path(), &["driver", "validate"])
            .status
            .code(),
        Some(0)
    );
    skill(&user, "present", "Also here", "b");
    let dup = busfactory(home.path(), &["driver", "validate", "--json"]);
    assert_eq!(dup.status.code(), Some(12));
    assert!(stdout(&dup).contains("duplicate skill name"));
}

#[test]
fn import_copies_claude_skills_into_the_project() {
    let home = xdg_temp();
    let proj = home.path().join("proj");
    fs::create_dir_all(proj.join(".busfactory")).unwrap();
    skill(
        &proj.join(".claude/skills"),
        "imported",
        "From elsewhere",
        "body",
    );
    let out = busfactory(home.path(), &["skill", "import", ".claude/skills"]);
    assert_eq!(out.status.code(), Some(0), "{}", stderr(&out));
    assert!(proj.join(".busfactory/skills/imported/SKILL.md").is_file());
    let listed = stdout(&busfactory(home.path(), &["skill", "list", "--names"]));
    assert_eq!(listed.trim(), "imported");
}

#[test]
fn a_bare_skill_file_is_a_warning_and_driver_validate_still_exits_zero() {
    let home = xdg_temp();
    let (project, _) = setup(home.path());
    fs::create_dir_all(project.join("old")).unwrap();
    fs::write(
        project.join("old/SKILL.md"),
        "just instructions, no frontmatter",
    )
    .unwrap();
    let drivers = home.path().join("proj/.busfactory/drivers");
    fs::create_dir_all(&drivers).unwrap();
    fs::write(
        drivers.join("a.md"),
        "---\nname: a\ndescription: d\nmodel: inherit\nskills: [old]\n---\nDo it.\n",
    )
    .unwrap();
    for args in [["driver", "validate"], ["skill", "validate"]] {
        let out = busfactory(home.path(), &args);
        assert_eq!(
            out.status.code(),
            Some(0),
            "{args:?}: {}{}",
            stdout(&out),
            stderr(&out)
        );
        assert!(
            stdout(&out).contains("warning:") && stdout(&out).contains("frontmatter"),
            "{}",
            stdout(&out)
        );
    }
}
