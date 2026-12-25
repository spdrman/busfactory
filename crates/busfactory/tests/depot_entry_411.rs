//! #411: `busfactory depot` and `doctor --depot` reach depot, and the rest of the
//! command line is what it was.

mod common;

fn run(args: &[&str]) -> (Option<i32>, String, String) {
    let home = busfactory_testkit::xdg_temp();
    let out = common::busfactory(home.path(), args);
    (
        out.status.code(),
        String::from_utf8_lossy(&out.stdout).into_owned(),
        String::from_utf8_lossy(&out.stderr).into_owned(),
    )
}

#[test]
fn depot_alone_needs_a_terminal() {
    let (code, stdout, stderr) = run(&["depot"]);
    assert_eq!(code, Some(201), "{stderr}");
    assert!(stderr.contains("needs a terminal"), "{stderr}");
    assert_eq!(stdout, "");
}

#[test]
fn depot_usage_errors_are_exit_2() {
    for args in [
        &["depot", "nosuch"][..],
        &["depot", "status", "not-an-id"],
        &["depot", "passengers", "--state", "sleeping"],
        &["depot", "submit", "--profile", "build"],
        &["depot", "cancel"],
    ] {
        let (code, _, stderr) = run(args);
        assert_eq!(code, Some(2), "{args:?}: {stderr}");
    }
    let (code, help, _) = run(&["depot", "--help"]);
    assert_eq!(code, Some(0));
    for action in [
        "serve",
        "run",
        "submit",
        "passengers",
        "status",
        "wait",
        "logs",
        "parcels",
        "cancel",
        "retry",
        "buses",
    ] {
        assert!(
            help.contains(action),
            "depot --help does not list {action}: {help}"
        );
    }
}

#[test]
fn the_prompt_and_the_other_commands_are_unchanged() {
    // depot's words are still just a prompt, or a flag of nothing, without `depot` first.
    let (code, _, stderr) = run(&["version", "depot"]);
    assert_eq!(code, Some(2), "{stderr}");
    let (code, help, _) = run(&["--help"]);
    assert_eq!(code, Some(0));
    assert!(
        help.contains("Usage: busfactory [OPTIONS] [PROMPT]"),
        "{help}"
    );
    let (code, _, stderr) = run(&["doctor", "--depot", "--session", "x"]);
    assert_eq!(code, Some(2), "{stderr}");
}
