//! #425: the command is `busfactory`. These run the built binary.

use std::process::Command;

fn out(args: &[&str]) -> String {
    let home = aibus_testkit::xdg_temp();
    let out = Command::new(env!("CARGO_BIN_EXE_busfactory"))
        .args(args)
        .env("HOME", home.path())
        .env("XDG_CONFIG_HOME", home.path().join("config"))
        .env("XDG_DATA_HOME", home.path().join("data"))
        .env("XDG_STATE_HOME", home.path().join("state"))
        .env("XDG_CACHE_HOME", home.path().join("cache"))
        .output()
        .expect("run busfactory");
    assert!(
        out.status.success(),
        "{args:?}: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    String::from_utf8(out.stdout).unwrap()
}

#[test]
fn version_and_help_say_busfactory() {
    assert!(out(&["version"]).starts_with(&format!("busfactory {} (", env!("CARGO_PKG_VERSION"))));
    assert!(out(&["--version"]).starts_with("busfactory "));
    assert!(out(&["--help"]).contains("Usage: busfactory"));
    assert!(out(&["account", "add", "--help"]).contains("Usage: busfactory account add"));
}

#[test]
fn completions_complete_busfactory() {
    for (shell, line) in [
        (
            "bash",
            "complete -F _busfactory_dynamic -o bashdefault -o default busfactory",
        ),
        ("zsh", "compdef _busfactory busfactory"),
        ("fish", "complete -c busfactory "),
        ("powershell", "-CommandName 'busfactory'"),
    ] {
        let script = out(&["completions", shell]);
        assert!(script.contains(line), "{shell} lacks {line:?}");
        for stale in ["_aibus", "-c aibus", "command aibus", "(aibus ", "'aibus'"] {
            assert!(!script.contains(stale), "{shell} still has {stale:?}");
        }
    }
}
