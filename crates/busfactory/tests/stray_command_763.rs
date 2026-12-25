mod common;

use busfactory_testkit::xdg_temp;
use common::{busfactory, stderr};

#[test]
fn an_unknown_first_word_followed_by_a_command_is_refused_before_anything_starts() {
    let word = ["zzz", "word"].concat();
    for args in [
        vec![word.as_str(), "run", "pr-review"],
        vec![word.as_str(), "run", "fix", "the bug"],
        vec![word.as_str(), "list"],
        vec!["--json", word.as_str(), "show", "x"],
    ] {
        let home = xdg_temp();
        let out = busfactory(home.path(), &args);
        let said = stderr(&out);
        assert_eq!(out.status.code(), Some(2), "{args:?}: {said}");
        assert!(said.contains("in quotes"), "{args:?}: {said}");
        assert!(
            said.contains(&format!("no command '{word}'")),
            "{args:?}: {said}"
        );
        assert!(out.stdout.is_empty(), "{args:?}");
        assert!(
            !home.path().join(".local/state/busfactory").exists(),
            "{args:?}"
        );
    }
}

#[test]
fn the_message_names_the_closest_command() {
    let home = xdg_temp();
    let out = busfactory(home.path(), &["rout", "list"]);
    let said = stderr(&out);
    assert_eq!(out.status.code(), Some(2), "{said}");
    assert!(said.contains("busfactory route"), "{said}");
}

#[test]
fn the_calls_that_work_today_are_not_touched() {
    for args in [
        vec!["version"],
        vec!["--model", "haiku", "version"],
        vec!["session", "list"],
        vec!["route", "list"],
        vec!["run", "--help"],
        vec!["help", "run"],
    ] {
        let home = xdg_temp();
        let out = busfactory(home.path(), &args);
        let said = stderr(&out);
        assert!(!said.contains("in quotes"), "{args:?}: {said}");
        assert_eq!(out.status.code(), Some(0), "{args:?}: {said}");
    }
}

#[test]
fn one_quoted_prompt_is_still_a_prompt() {
    let home = xdg_temp();
    let out = busfactory(home.path(), &["fix the build and run the tests"]);
    let said = stderr(&out);
    assert!(!said.contains("in quotes"), "{said}");
    assert!(!said.contains("no command"), "{said}");
}
