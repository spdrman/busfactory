//! #411: `busfactory --devq` and `doctor --devq` reach devq, and the rest of the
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
fn devq_alone_needs_a_terminal() {
    let (code, stdout, stderr) = run(&["--devq"]);
    assert_eq!(code, Some(201), "{stderr}");
    assert!(stderr.contains("needs a terminal"), "{stderr}");
    assert_eq!(stdout, "");
}

#[test]
fn devq_usage_errors_are_exit_2() {
    for args in [
        &["--devq", "nosuch"][..],
        &["--devq", "status", "not-an-id"],
        &["--devq", "list", "--state", "sleeping"],
        &["--devq", "submit", "--profile", "build"],
        &["--devq", "cancel"],
    ] {
        let (code, _, stderr) = run(args);
        assert_eq!(code, Some(2), "{args:?}: {stderr}");
    }
    let (code, help, _) = run(&["--devq", "--help"]);
    assert_eq!(code, Some(0));
    for action in [
        "serve",
        "run",
        "submit",
        "list",
        "status",
        "wait",
        "logs",
        "artifacts",
        "cancel",
        "retry",
        "workers",
    ] {
        assert!(
            help.contains(action),
            "--devq --help does not list {action}: {help}"
        );
    }
}

#[test]
fn the_prompt_and_the_other_commands_are_unchanged() {
    // devq's words are still just a prompt, or a flag of nothing, without `--devq` first.
    let (code, _, stderr) = run(&["version", "--devq"]);
    assert_eq!(code, Some(2), "{stderr}");
    let (code, help, _) = run(&["--help"]);
    assert_eq!(code, Some(0));
    assert!(
        help.contains("Usage: busfactory [OPTIONS] [PROMPT]"),
        "{help}"
    );
    let (code, _, stderr) = run(&["doctor", "--devq", "--session", "x"]);
    assert_eq!(code, Some(2), "{stderr}");
}
