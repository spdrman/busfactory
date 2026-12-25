//! #478 (J9): `sessions list` says what is missing for each session, `sessions hooks install`
//! finds the config directory from CLAUDE_CONFIG_DIR, and the docs say which allow list applies
//! to an attached session.

mod common;

use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};

use common::*;

fn fixture(name: &str) -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("../../fixtures/claude-code/tap-355")
        .join(name)
}

fn fake_claude(dir: &Path) -> PathBuf {
    let bin = dir.join("bin");
    fs::create_dir_all(&bin).unwrap();
    let script = format!(
        "#!/bin/sh\nif [ \"$1 $2\" = 'agents --json' ]; then cat '{}'; exit 0; fi\nexit 99\n",
        fixture("drivers.json").display()
    );
    let p = bin.join("claude");
    fs::write(&p, script).unwrap();
    fs::set_permissions(&p, fs::Permissions::from_mode(0o755)).unwrap();
    bin
}

#[test]
fn j478_list_json_names_what_is_missing_for_each_session() {
    let home = busfactory_testkit::xdg_temp();
    let bin = fake_claude(home.path());
    let mut c = command(home.path());
    c.env("PATH", format!("{}:/usr/bin:/bin", bin.display()))
        .env("XDG_STATE_HOME", home.path().join("state"))
        .env("CLAUDE_CONFIG_DIR", home.path().join("cfg"))
        .env("BUSFACTORY_CONFIG", home.path().join("none.toml"));
    let o = c.args(["--json", "sessions", "list"]).output().unwrap();
    assert!(o.status.success(), "{}", stderr(&o));
    let rows: serde_json::Value = serde_json::from_slice(&o.stdout).unwrap();
    let row = rows
        .as_array()
        .unwrap()
        .iter()
        .find(|r| {
            r["client"] == "claude"
                && r["session_id"]
                    .as_str()
                    .is_some_and(|s| s.starts_with("2222"))
        })
        .unwrap();
    assert_eq!(
        row["missing"],
        serde_json::json!(["no hooks", "no inbox socket", "attach not accepted"]),
        "{row}"
    );
}

#[test]
fn j478_list_text_says_it_in_plain_words() {
    let home = busfactory_testkit::xdg_temp();
    let bin = fake_claude(home.path());
    let mut c = command(home.path());
    c.env("PATH", format!("{}:/usr/bin:/bin", bin.display()))
        .env("XDG_STATE_HOME", home.path().join("state"))
        .env("CLAUDE_CONFIG_DIR", home.path().join("cfg"))
        .env("BUSFACTORY_CONFIG", home.path().join("none.toml"));
    let o = c.args(["sessions", "list"]).output().unwrap();
    let text = String::from_utf8_lossy(&o.stdout).into_owned();
    assert!(
        text.contains("missing: no hooks, no inbox socket, attach not accepted"),
        "{text}"
    );
}

#[test]
fn j478_hooks_install_finds_claude_config_dir_without_config_dir() {
    let home = busfactory_testkit::xdg_temp();
    let cfg = home.path().join("claude-a");
    fs::create_dir_all(&cfg).unwrap();
    let mut c = command(home.path());
    c.env("XDG_STATE_HOME", home.path().join("state"))
        .env("CLAUDE_CONFIG_DIR", &cfg)
        .env("BUSFACTORY_CONFIG", home.path().join("none.toml"));
    let o = c
        .args([
            "sessions", "hooks", "install", "--client", "claude", "--yes",
        ])
        .output()
        .unwrap();
    assert!(o.status.success(), "{}", stderr(&o));
    let now = fs::read_to_string(cfg.join("settings.json")).unwrap();
    assert!(now.contains("busfactory-tap-hook.sh"), "{now}");
    assert!(!home.path().join(".claude/settings.json").exists());
}

#[test]
fn j478_hooks_uninstall_with_claude_config_dir_takes_the_entries_out() {
    let home = busfactory_testkit::xdg_temp();
    let cfg = home.path().join("claude-a");
    fs::create_dir_all(&cfg).unwrap();
    let run = |what: &str| {
        let mut c = command(home.path());
        c.env("XDG_STATE_HOME", home.path().join("state"))
            .env("CLAUDE_CONFIG_DIR", &cfg)
            .env("BUSFACTORY_CONFIG", home.path().join("none.toml"));
        let o = c
            .args(["sessions", "hooks", what, "--client", "claude", "--yes"])
            .output()
            .unwrap();
        assert!(o.status.success(), "{}", stderr(&o));
    };
    run("install");
    run("uninstall");
    let now = fs::read_to_string(cfg.join("settings.json")).unwrap_or_default();
    assert!(!now.contains("busfactory-tap-hook.sh"), "{now}");
}

#[test]
fn j478_the_docs_say_the_attached_sessions_own_allow_list_applies() {
    let docs =
        fs::read_to_string(PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../docs/MCP.md"))
            .unwrap();
    assert!(
        docs.contains("## Connecting to a session that is already open"),
        "heading"
    );
    assert!(
        docs.contains("allow list of the attached session applies")
            && docs.contains("not the driver's tool list"),
        "the allow list rule is written down"
    );
}

#[test]
fn j478_coverage_map_rows_for_sessions_send_and_hooks_are_decided() {
    let doc =
        fs::read_to_string(PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../docs/MCP.md"))
            .unwrap();
    for cmd in [
        "sessions send",
        "sessions hooks install",
        "sessions hooks uninstall",
    ] {
        let row = doc
            .lines()
            .find(|l| l.starts_with(&format!("| `{cmd}` |")))
            .unwrap_or_else(|| panic!("no row for {cmd}"));
        assert!(
            !row.contains("#478"),
            "`{cmd}` is still planned in #478: {row}"
        );
    }
}
