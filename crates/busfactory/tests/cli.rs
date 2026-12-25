//! The command line surface: what runs and what the config commands do.

mod common;

use std::fs;

use busfactory_testkit::xdg_temp;
use common::{busfactory, command, stderr};

const KEY_MSG: &str =
    "credentials do not go in config; run: busfactory account add <name> --key-stdin";

fn stdout(out: &std::process::Output) -> String {
    String::from_utf8_lossy(&out.stdout).into_owned()
}

#[test]
fn version_prints_and_exits_0() {
    let home = xdg_temp();
    let out = busfactory(home.path(), &["version"]);
    assert_eq!(out.status.code(), Some(0));
    // `busfactory <version> (commit <sha>)`, with `tag <tag>, ` before the commit on a tagged build.
    let text = stdout(&out);
    let prefix = format!("busfactory {} (", env!("CARGO_PKG_VERSION"));
    assert!(
        text.starts_with(&prefix) && text.contains("commit ") && text.ends_with(")\n"),
        "{text}"
    );
    let json: serde_json::Value =
        serde_json::from_str(&stdout(&busfactory(home.path(), &["version", "--json"]))).unwrap();
    assert_eq!(json["version"], env!("CARGO_PKG_VERSION"));
    assert!(json["commit"].as_str().is_some_and(|c| !c.is_empty()));
}

#[test]
fn help_lists_every_top_level_command() {
    let home = xdg_temp();
    let out = busfactory(home.path(), &["--help"]);
    assert_eq!(out.status.code(), Some(0));
    let text = stdout(&out);
    for c in [
        "run",
        "driver",
        "account",
        "session",
        "transfer",
        "logbook",
        "memory",
        "route",
        "config",
        "init",
        "doctor",
        "completions",
        "version",
        "--permission-mode",
        "--trace",
    ] {
        assert!(text.contains(c), "--help does not mention {c}");
    }
}

#[test]
fn an_unknown_subcommand_or_flag_is_a_usage_error() {
    let home = xdg_temp();
    assert_eq!(
        busfactory(home.path(), &["frobnicate", "--x"])
            .status
            .code(),
        Some(2)
    );
    assert_eq!(
        busfactory(home.path(), &["--no-such-flag", "version"])
            .status
            .code(),
        Some(2)
    );
}

#[test]
fn config_path_shows_both_files_and_honours_the_overrides() {
    let home = xdg_temp();
    let out = busfactory(home.path(), &["config", "path"]);
    let h = home.path().display();
    // The project line comes from the process's working directory, which is the resolved path
    // (`/private/var/...` where the temp dir is `/var/...`); the user line comes from `HOME` as set.
    let real = fs::canonicalize(home.path()).unwrap();
    let r = real.display();
    assert_eq!(
        stdout(&out),
        format!("user\t{h}/.config/busfactory/config.toml\nproject\t{r}/proj/.busfactory/settings.toml\n")
    );
    let out = command(home.path())
        .env("XDG_CONFIG_HOME", "/xdg/c")
        .args(["config", "path", "--cwd", "/some/where"])
        .output()
        .unwrap();
    assert_eq!(
        stdout(&out),
        "user\t/xdg/c/busfactory/config.toml\nproject\t/some/where/.busfactory/settings.toml\n"
    );
    let out = command(home.path())
        .env("BUSFACTORY_CONFIG", "/etc/a.toml")
        .args(["config", "path"])
        .output()
        .unwrap();
    assert!(stdout(&out).starts_with("user\t/etc/a.toml\n"));
}

#[test]
fn config_init_writes_defaults_once_and_validate_and_show_agree() {
    let home = xdg_temp();
    let h = home.path();
    assert_eq!(busfactory(h, &["config", "init"]).status.code(), Some(0));
    let file = h.join(".config/busfactory/config.toml");
    let text = fs::read_to_string(&file).unwrap();
    assert!(text.contains("[limits]") && text.contains("max_turns = 50"));
    // A second init refuses to overwrite.
    assert_eq!(busfactory(h, &["config", "init"]).status.code(), Some(1));
    assert_eq!(fs::read_to_string(&file).unwrap(), text);

    let v = busfactory(h, &["config", "validate"]);
    assert_eq!((v.status.code(), stdout(&v).as_str()), (Some(0), "ok\n"));

    let shown = busfactory(h, &["config", "show"]);
    assert_eq!(shown.status.code(), Some(0));
    assert!(stdout(&shown).contains("tick_hz = 30"));
    let json = busfactory(h, &["config", "show", "--json"]);
    let v: serde_json::Value = serde_json::from_str(&stdout(&json)).unwrap();
    assert_eq!(v["limits"]["max_turns"], 50);
    assert_eq!(v["navigator"]["threshold"], 0.85);
}

#[test]
fn an_empty_config_is_valid_and_project_settings_override_it() {
    let home = xdg_temp();
    let h = home.path();
    fs::create_dir_all(h.join(".config/busfactory")).unwrap();
    fs::write(h.join(".config/busfactory/config.toml"), "").unwrap();
    assert_eq!(
        busfactory(h, &["config", "validate"]).status.code(),
        Some(0)
    );

    fs::write(
        h.join(".config/busfactory/config.toml"),
        "[limits]\nmax_turns = 10\n[hooks]\nstop = [{ command = \"a.sh\" }]\n",
    )
    .unwrap();
    fs::create_dir_all(h.join("proj/.busfactory")).unwrap();
    fs::write(
        h.join("proj/.busfactory/settings.toml"),
        "[limits]\nmax_turns = 20\n[hooks]\nstop = [{ command = \"b.sh\" }]\n",
    )
    .unwrap();
    let v: serde_json::Value =
        serde_json::from_str(&stdout(&busfactory(h, &["config", "show", "--json"]))).unwrap();
    assert_eq!(v["limits"]["max_turns"], 20);
    assert_eq!(v["hooks"]["stop"].as_array().unwrap().len(), 2);
    assert_eq!(v["hooks"]["stop"][1]["command"], "b.sh");
}

#[test]
fn validate_exits_3_with_path_and_line_and_the_exact_key_message() {
    let home = xdg_temp();
    let h = home.path();
    fs::create_dir_all(h.join(".config/busfactory")).unwrap();
    let file = h.join(".config/busfactory/config.toml");

    fs::write(
        &file,
        "[defaults]\nmodel = \"x\"\n\n[[account]]\nname = \"w\"\nprovider = \"anthropic\"\nauth = { key = \"sk-ant-abc\" }\n",
    )
    .unwrap();
    let out = busfactory(h, &["config", "validate"]);
    assert_eq!(out.status.code(), Some(3));
    assert_eq!(
        stderr(&out),
        format!("busfactory: config: {}:7: {KEY_MSG}\n", file.display())
    );

    fs::write(&file, "[limits\nmax_turns = 1\n").unwrap();
    let out = busfactory(h, &["config", "validate"]);
    assert_eq!(out.status.code(), Some(3));
    assert!(stderr(&out).contains("config.toml:1:"), "{}", stderr(&out));

    fs::write(&file, "[navigator]\nthreshold = 7.0\n").unwrap();
    let out = busfactory(h, &["config", "validate"]);
    assert_eq!(out.status.code(), Some(3));
    assert!(
        stderr(&out).contains("config.toml:2: navigator.threshold"),
        "{}",
        stderr(&out)
    );
}
