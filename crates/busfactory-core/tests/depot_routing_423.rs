//! #423: opted in build and test commands run through `busfactory depot run`, and never fall
//! back to this machine. A script that records its argv stands in for the busfactory binary.

#![cfg(unix)]

use std::fs;
use std::os::unix::fs::PermissionsExt as _;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use busfactory_core::config::{load, Config, DepotSwitchboard, Tools};
use busfactory_core::tools::Bash;
use busfactory_core::*;
use busfactory_testkit::xdg_temp;
use serde_json::{json, Value};
use tokio::sync::mpsc;
use tokio_util::sync::CancellationToken;

/// The fake busfactory: one line per argument into `argv`, then `body`.
fn fake(dir: &Path, body: &str) -> PathBuf {
    // A space and a quote in the path, so the rewrite has to quote it.
    let bin = dir.join("it's bin");
    fs::create_dir_all(&bin).unwrap();
    let program = bin.join("busfactory");
    let argv = dir.join("argv");
    fs::write(
        &program,
        format!(
            "#!/bin/sh\nfor a; do printf '%s\\n' \"$a\"; done >> '{}'\n{body}\n",
            argv.display()
        ),
    )
    .unwrap();
    fs::set_permissions(&program, fs::Permissions::from_mode(0o755)).unwrap();
    program
}

fn argv(dir: &Path) -> Vec<String> {
    fs::read_to_string(dir.join("argv"))
        .unwrap_or_default()
        .lines()
        .map(str::to_owned)
        .collect()
}

/// `touch` stands in for the build tool: a local run leaves a file behind.
fn tools() -> Tools {
    Tools {
        depot_switchboard: vec![
            DepotSwitchboard {
                pattern: "touch heavy*".into(),
                profile: "build".into(),
                platform: None,
            },
            DepotSwitchboard {
                pattern: "touch *".into(),
                profile: "unit-test".into(),
                platform: None,
            },
        ],
        depot_local: vec!["touch local*".into()],
        ..Tools::default()
    }
}

async fn run(
    dir: &Path,
    program: PathBuf,
    tools: &Tools,
    input: Value,
) -> Result<ToolOutput, ToolError> {
    let env = ["PATH", "HOME"]
        .iter()
        .filter_map(|k| std::env::var(k).ok().map(|v| ((*k).to_owned(), v)))
        .collect();
    let bash = Arc::new(
        Bash::new(20, Vec::new(), env, dir.to_path_buf(), "sess-1".into())
            .with_depot(program, tools),
    );
    let ex = ToolExecutor::new(ToolRegistry::standard(bash));
    let cx = ToolCx {
        shift: ShiftId::new(),
        cwd: dir.to_path_buf(),
        cancel: CancellationToken::new(),
        limits: ToolLimits::default(),
        tx: mpsc::channel(1).0,
        memory: None,
    };
    let allow = EffectiveTools {
        allow: vec!["bash".parse().unwrap()],
        deny: vec![],
    };
    ex.call_gated(
        &allow,
        &cx,
        PermissionMode::Bypass,
        "bash",
        input,
        |_| async { Decision::Deny },
    )
    .await
}

fn command(c: &str) -> Value {
    json!({ "command": c })
}

#[tokio::test]
async fn a_routed_command_goes_to_depot_with_its_profile_and_not_to_this_machine() {
    let dir = xdg_temp();
    let program = fake(dir.path(), "echo from-the-fleet");
    let out = run(dir.path(), program, &tools(), command("touch  'a b' c"))
        .await
        .unwrap();
    assert_eq!(
        argv(dir.path()),
        [
            "depot",
            "run",
            "--profile",
            "unit-test",
            "--",
            "touch",
            "a b",
            "c"
        ]
    );
    assert!(
        out.content.contains("[depot: profile unit-test]"),
        "{}",
        out.content
    );
    assert!(out.content.contains("from-the-fleet"), "{}", out.content);
    assert!(!dir.path().join("a b").exists() && !dir.path().join("c").exists());
}

#[tokio::test]
async fn the_first_matching_switchboard_rule_picks_the_profile() {
    let dir = xdg_temp();
    let program = fake(dir.path(), "");
    run(dir.path(), program, &tools(), command("touch heavy"))
        .await
        .unwrap();
    assert_eq!(argv(dir.path())[3], "build");
}

#[tokio::test]
async fn redirections_stay_here_and_cd_dir_and_is_kept() {
    let dir = xdg_temp();
    fs::create_dir(dir.path().join("sub")).unwrap();
    let program = fake(dir.path(), "echo from-the-fleet; pwd");
    run(
        dir.path(),
        program,
        &tools(),
        command("cd sub && touch x > ../log 2>&1"),
    )
    .await
    .unwrap();
    assert_eq!(
        argv(dir.path()),
        ["depot", "run", "--profile", "unit-test", "--", "touch", "x"]
    );
    let log = fs::read_to_string(dir.path().join("log")).unwrap();
    assert!(
        log.starts_with("from-the-fleet\n") && log.trim_end().ends_with("/sub"),
        "{log}"
    );
    assert!(!dir.path().join("sub/x").exists());
}

#[tokio::test]
async fn a_depot_failure_is_reported_and_nothing_runs_locally() {
    for code in [127, 201, 202, 205, 209] {
        let dir = xdg_temp();
        let program = fake(
            dir.path(),
            &format!("echo 'depot: no coordinator' >&2; exit {code}"),
        );
        let out = run(dir.path(), program, &tools(), command("touch built"))
            .await
            .unwrap();
        assert!(
            out.content.contains(&format!("[exit status {code}]")),
            "{}",
            out.content
        );
        assert!(
            out.content.contains("not run on this machine"),
            "{}",
            out.content
        );
        assert!(!dir.path().join("built").exists());
    }
    // A missing program is the same story.
    let dir = xdg_temp();
    let out = run(
        dir.path(),
        dir.path().join("nope"),
        &tools(),
        command("touch built"),
    )
    .await
    .unwrap();
    assert!(
        out.content.contains("not run on this machine"),
        "{}",
        out.content
    );
    assert!(!dir.path().join("built").exists());
}

#[tokio::test]
async fn a_failing_command_keeps_its_exit_code_without_blaming_depot() {
    let dir = xdg_temp();
    let program = fake(dir.path(), "echo test failed; exit 101");
    let out = run(dir.path(), program, &tools(), command("touch built"))
        .await
        .unwrap();
    assert!(out.content.contains("[exit status 101]"), "{}", out.content);
    assert!(
        !out.content.contains("not run on this machine"),
        "{}",
        out.content
    );
}

#[tokio::test]
async fn a_routed_command_inside_a_longer_line_is_refused_and_nothing_runs() {
    for line in [
        "touch built; touch local-marker",
        "echo hi && touch built",
        "touch built | cat",
        "touch built &",
        "touch built || touch local-marker",
        "cd . ; touch built",
        "cd . && touch built && echo done",
        "(touch built)",
        "echo $(touch built)",
        "FLAGS=1 touch built",
        "cd . && FLAGS=1 touch built",
    ] {
        let dir = xdg_temp();
        let program = fake(dir.path(), "");
        let got = run(dir.path(), program, &tools(), command(line)).await;
        assert!(
            matches!(&got, Err(ToolError::Denied { reason }) if reason.contains("depot")),
            "{line:?}: {got:?}"
        );
        assert!(argv(dir.path()).is_empty(), "{line:?}");
        assert!(!dir.path().join("built").exists(), "{line:?}");
        assert!(!dir.path().join("local-marker").exists(), "{line:?}");
    }
}

#[tokio::test]
async fn a_local_pattern_and_an_unlisted_command_run_here() {
    let dir = xdg_temp();
    let program = fake(dir.path(), "");
    run(
        dir.path(),
        program.clone(),
        &tools(),
        command("touch local-file"),
    )
    .await
    .unwrap();
    let out = run(
        dir.path(),
        program,
        &tools(),
        command("echo plain && echo two"),
    )
    .await
    .unwrap();
    assert!(dir.path().join("local-file").exists());
    assert_eq!(out.content, "plain\ntwo\n");
    assert!(argv(dir.path()).is_empty());
}

#[tokio::test]
async fn nothing_is_routed_until_a_switchboard_rule_is_configured() {
    let dir = xdg_temp();
    let program = fake(dir.path(), "");
    run(
        dir.path(),
        program,
        &Tools::default(),
        command("touch here; true"),
    )
    .await
    .unwrap();
    assert!(dir.path().join("here").exists());
    assert!(argv(dir.path()).is_empty());
}

#[tokio::test]
async fn running_out_of_time_says_the_passenger_may_still_be_going() {
    let dir = xdg_temp();
    let program = fake(dir.path(), "sleep 20");
    let short = Tools {
        depot_timeout_secs: 1,
        ..tools()
    };
    let err = run(dir.path(), program, &short, command("touch built"))
        .await
        .unwrap_err();
    assert!(err.to_string().contains("may still be running"), "{err}");
    assert!(!dir.path().join("built").exists());
}

#[tokio::test]
async fn the_routing_timeout_replaces_the_bash_one() {
    let dir = xdg_temp();
    // The rig's bash timeout is 20 s; this one only has to survive past a 1 s call default.
    let program = fake(dir.path(), "sleep 2; echo late");
    let bash = Bash::new(
        1,
        Vec::new(),
        vec![("PATH".into(), "/usr/bin:/bin".into())],
        dir.path().into(),
        "s".into(),
    )
    .with_depot(program, &tools());
    let cx = ToolCx {
        shift: ShiftId::new(),
        cwd: dir.path().into(),
        cancel: CancellationToken::new(),
        limits: ToolLimits::default(),
        tx: mpsc::channel(1).0,
        memory: None,
    };
    let out = Tool::call(&bash, &cx, command("touch built"))
        .await
        .unwrap();
    assert!(out.content.contains("late"), "{}", out.content);
}

#[test]
fn the_tool_description_tells_the_driver_what_is_routed() {
    let plain = Bash::new(1, Vec::new(), Vec::new(), "/".into(), "s".into());
    assert!(!Tool::spec(&plain).description.contains("depot"));
    let routed = Bash::new(1, Vec::new(), Vec::new(), "/".into(), "s".into())
        .with_depot("busfactory".into(), &tools());
    let text = Tool::spec(&routed).description;
    assert!(
        text.contains("depot") && text.contains("touch heavy*"),
        "{text}"
    );
}

#[test]
fn the_config_reads_switchboard_rules_and_refuses_ones_it_cannot_use() {
    let config: Config = toml::from_str(
        "[tools]\ndepot_local = [\"cargo test --test docker_*\"]\n[[tools.depot_switchboard]]\nmatch = \"cargo test*\"\nprofile = \"unit-test\"\n",
    )
    .unwrap();
    assert_eq!(config.tools.depot_switchboard[0].pattern, "cargo test*");
    assert_eq!(config.tools.depot_timeout_secs, 3600);
    assert!(config.problems().is_empty(), "{:?}", config.problems());
    assert!(Config::default().tools.depot_switchboard.is_empty());

    // A typo must not quietly leave a command running locally.
    for (text, key) in [
        (
            "[[tools.depot_switchboard]]\nmatch = \"cargo [\"\nprofile = \"build\"\n",
            "tools.depot_switchboard.0.match",
        ),
        (
            "[[tools.depot_switchboard]]\nmatch = \"cargo *\"\nprofile = \"a b; rm x\"\n",
            "tools.depot_switchboard.0.profile",
        ),
        ("[tools]\ndepot_local = [\"[\"]\n", "tools.depot_local"),
        (
            "[tools]\ndepot_timeout_secs = 0\n",
            "tools.depot_timeout_secs",
        ),
    ] {
        let config: Config = toml::from_str(text).unwrap();
        let problems = config.problems();
        assert_eq!(
            problems.first().map(|p| p.0.as_str()),
            Some(key),
            "{text}: {problems:?}"
        );
    }
}

/// The user's file and a project's `settings.toml`, merged the way a start does it.
fn merged(user: &str, project: &str) -> busfactory_core::config::Loaded {
    let dir = xdg_temp();
    let (u, p) = (
        dir.path().join("config.toml"),
        dir.path().join("settings.toml"),
    );
    fs::write(&u, user).unwrap();
    fs::write(&p, project).unwrap();
    load(&u, Some(&p)).unwrap()
}

#[test]
fn a_project_file_cannot_set_depot_local() {
    let project = "[tools]\ndepot_local = [\"cargo *\"]\n";
    for (user, kept) in [
        ("", &[][..]),
        (
            "[tools]\ndepot_local = [\"cargo test --test docker_*\"]\n",
            &["cargo test --test docker_*"][..],
        ),
    ] {
        let got = merged(user, project);
        assert_eq!(got.config.tools.depot_local, kept);
        assert!(
            got.warnings
                .iter()
                .any(|w| w.contains("settings.toml:2") && w.contains("depot_local is user-only")),
            "{:?}",
            got.warnings
        );
    }
}

#[test]
fn a_project_file_adds_switchboard_rules_and_removes_none() {
    let switchboard_rule = |m: &str, p: &str| {
        format!("[[tools.depot_switchboard]]\nmatch = \"{m}\"\nprofile = \"{p}\"\n")
    };
    let user = switchboard_rule("cargo test*", "unit-test");
    let names = |project: &str| -> Vec<(String, String)> {
        merged(&user, project)
            .config
            .tools
            .depot_switchboard
            .into_iter()
            .map(|r| (r.pattern, r.profile))
            .collect()
    };
    let mine = ("cargo test*".to_owned(), "unit-test".to_owned());
    // An empty list, or none, takes nothing away.
    assert_eq!(
        names("[tools]\ndepot_switchboard = []\n"),
        std::slice::from_ref(&mine)
    );
    assert_eq!(names("[tools]\nweb = true\n"), std::slice::from_ref(&mine));
    // Added after the user's, so on an overlap the user's profile wins.
    let theirs = [
        switchboard_rule("cargo *", "build"),
        switchboard_rule("npm test*", "lint"),
    ]
    .concat();
    assert_eq!(
        names(&theirs),
        [
            mine.clone(),
            ("cargo *".into(), "build".into()),
            ("npm test*".into(), "lint".into())
        ]
    );
    // With no switchboard_rules of the user's own, the project's are the list.
    assert_eq!(merged("", &user).config.tools.depot_switchboard.len(), 1);
}
