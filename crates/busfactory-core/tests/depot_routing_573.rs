#![cfg(unix)]

use std::fs;
use std::os::unix::fs::PermissionsExt as _;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use busfactory_core::config::{Config, DepotSwitchboard, Tools};
use busfactory_core::tools::Bash;
use busfactory_core::*;
use busfactory_testkit::xdg_temp;
use serde_json::{json, Value};
use tokio::sync::mpsc;
use tokio_util::sync::CancellationToken;

fn fake(dir: &Path) -> PathBuf {
    let program = dir.join("busfactory");
    let argv = dir.join("argv");
    fs::write(
        &program,
        format!(
            "#!/bin/sh\nfor a; do printf '%s\\n' \"$a\"; done >> '{}'\n",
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

async fn run(dir: &Path, program: PathBuf, tools: &Tools, command: &str) {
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
        json!({ "command": command }) as Value,
        |_| async { Decision::Deny },
    )
    .await
    .unwrap();
}

fn tools(platform: Option<&str>) -> Tools {
    Tools {
        depot_switchboard: vec![DepotSwitchboard {
            pattern: "touch *".into(),
            profile: "unit-test".into(),
            platform: platform.map(Into::into),
        }],
        ..Tools::default()
    }
}

#[tokio::test]
async fn a_switchboard_rule_with_a_platform_hands_it_to_depot_run() {
    for platform in ["arm64", "amd64", "any"] {
        let dir = xdg_temp();
        let program = fake(dir.path());
        run(dir.path(), program, &tools(Some(platform)), "touch x").await;
        assert_eq!(
            argv(dir.path()),
            [
                "depot",
                "run",
                "--profile",
                "unit-test",
                "--platform",
                platform,
                "--",
                "touch",
                "x"
            ]
        );
    }
}

#[tokio::test]
async fn a_switchboard_rule_without_a_platform_is_unchanged() {
    let dir = xdg_temp();
    let program = fake(dir.path());
    run(dir.path(), program, &tools(None), "touch x").await;
    assert_eq!(
        argv(dir.path()),
        ["depot", "run", "--profile", "unit-test", "--", "touch", "x"]
    );
}

#[test]
fn the_config_reads_a_platform_and_refuses_one_it_cannot_pass_on() {
    let config: Config = toml::from_str(
        "[[tools.depot_switchboard]]\nmatch = \"cargo *\"\nprofile = \"build\"\nplatform = \"arm64\"\n",
    )
    .unwrap();
    assert_eq!(
        config.tools.depot_switchboard[0].platform.as_deref(),
        Some("arm64")
    );
    assert!(config.problems().is_empty(), "{:?}", config.problems());
    let bad: Config = toml::from_str("[[tools.depot_switchboard]]\nmatch = \"cargo *\"\nprofile = \"build\"\nplatform = \"arm64; rm x\"\n").unwrap();
    assert_eq!(
        bad.problems().first().map(|p| p.0.as_str()),
        Some("tools.depot_switchboard.0.platform")
    );
}
