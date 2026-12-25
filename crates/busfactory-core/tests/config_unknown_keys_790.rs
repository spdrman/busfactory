use std::path::Path;

use busfactory_core::config::parse_file;

const SECRET: &str = "sk-live-4f9a1c77";

fn refused(text: &str) -> String {
    parse_file(Path::new("config.toml"), text)
        .unwrap_err()
        .to_string()
}

#[test]
fn every_unknown_key_of_the_file_is_listed_in_one_refusal_790() {
    let said = refused(
        "[tools]\nbash_timeout_sec = 5\nread_max_line = 9\n\n[control]\npresnt = true\n\n[limits]\nmax_turn = 2\n",
    );
    for (line, key) in [
        (2, "tools.bash_timeout_sec"),
        (3, "tools.read_max_line"),
        (6, "control.presnt"),
        (9, "limits.max_turn"),
    ] {
        assert!(
            said.contains(&format!("config.toml:{line}: unknown key {key}")),
            "{key}: {said}"
        );
    }
}

#[test]
fn each_key_names_the_closest_known_key_of_its_own_table_790() {
    let said =
        refused("[tools]\nbash_timeout_sec = 5\nread_max_line = 9\n[control]\npresnt = true\n");
    for (key, near) in [
        ("tools.bash_timeout_sec", "tools.bash_timeout_secs"),
        ("tools.read_max_line", "tools.read_max_lines"),
        ("control.presnt", "control.present"),
    ] {
        let row = said.lines().find(|l| l.contains(key)).unwrap();
        assert!(row.contains(&format!("did you mean {near}?")), "{said}");
    }
}

#[test]
fn a_key_that_is_not_close_to_anything_gets_no_suggestion_790() {
    let said = refused("[tools]\nzzzzqqqq = 1\n");
    assert!(said.contains("unknown key tools.zzzzqqqq"), "{said}");
    assert!(!said.contains("did you mean"), "{said}");
}

#[test]
fn a_suggestion_never_comes_from_another_table_790() {
    let said = refused("[tools]\nmax_turns = 1\n");
    assert!(said.contains("unknown key tools.max_turns"), "{said}");
    assert!(!said.contains("limits.max_turns"), "{said}");
}

#[test]
fn a_value_next_to_an_unknown_key_is_never_printed_790() {
    let said = refused(&format!(
        "[tools]\nbash_timeout_sec = \"{SECRET}\"\nzzzzqqqq = \"{SECRET}\"\n"
    ));
    assert!(said.contains("tools.bash_timeout_sec"), "{said}");
    assert!(!said.contains(SECRET), "{said}");
}

#[test]
fn the_migration_page_is_named_only_when_there_is_more_than_one_key_790() {
    let many = refused("[tools]\nbash_timeout_sec = 5\nread_max_line = 9\n");
    assert!(many.contains("docs/MIGRATION.md"), "{many}");
    let one = refused("[tools]\nbash_timeout_sec = 5\n");
    assert!(!one.contains("docs/MIGRATION.md"), "{one}");
}

#[test]
fn a_single_unknown_key_keeps_its_line_and_stays_one_line_790() {
    let e = parse_file(
        Path::new("config.toml"),
        "[ui]\nmouse = true\n[tools]\nzzzzqqqq = 1\n",
    )
    .unwrap_err();
    assert_eq!(e.line, Some(4));
    assert_eq!(e.message, "unknown key tools.zzzzqqqq");
}

#[test]
fn a_key_that_only_warns_names_its_closest_key_too_790() {
    let (_, warnings) = parse_file(Path::new("config.toml"), "[limits]\nmax_turn = 6\n").unwrap();
    assert_eq!(
        warnings,
        ["config.toml:2: unknown key limits.max_turn, did you mean limits.max_turns?"]
    );
}

#[test]
fn unknown_keys_that_only_warn_are_listed_in_the_refusal_when_a_stopping_one_is_there_790() {
    let said = refused("[limits]\nmax_turn = 6\n[tools]\nbash_timeout_sec = 5\n");
    assert!(said.contains("limits.max_turn"), "{said}");
    assert!(said.contains("tools.bash_timeout_sec"), "{said}");
}
