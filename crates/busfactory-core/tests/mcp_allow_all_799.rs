use busfactory_core::config::Config;
use busfactory_core::mcp_caps::{Policy, ALL};
use serde_json::Value;

fn allowed(p: &Policy) -> Vec<String> {
    p.view("editor", true)["allowed"]
        .as_array()
        .unwrap()
        .iter()
        .map(|v| v.as_str().unwrap().to_owned())
        .collect()
}

fn rev(p: &Policy) -> u64 {
    p.view("editor", true)["rev"].as_u64().unwrap()
}

fn off_line(p: &Policy) -> String {
    p.status()
        .lines()
        .find(|l| l.starts_with("off") || l.contains("are off") || l.contains("is off"))
        .unwrap_or("")
        .to_owned()
}

#[test]
fn allow_all_switches_every_capability_on_and_says_it_covers_later_ones() {
    let mut p = Policy::default();
    let said = p.keyboard(true, "all", None).unwrap();
    assert!(said.contains("added later"), "{said}");
    assert!(said.contains("/mcp deny all"), "{said}");
    let mut on = allowed(&p);
    on.sort();
    let mut every: Vec<String> = ALL.iter().map(|c| (*c).to_owned()).collect();
    every.sort();
    assert_eq!(on, every);
    assert_eq!(p.view("editor", true)["denied"], Value::Array(vec![]));
    assert_eq!(p.saved(), ["all"]);
}

#[test]
fn allow_all_twice_is_already_on_and_changes_nothing() {
    let mut p = Policy::default();
    p.keyboard(true, "all", None).unwrap();
    let before = rev(&p);
    let said = p.keyboard(true, "all", None).unwrap();
    assert!(said.contains("already on"), "{said}");
    assert_eq!(rev(&p), before);
}

#[test]
fn allow_all_after_a_deny_puts_the_denied_one_back() {
    let mut p = Policy::default();
    p.keyboard(true, "write", None).unwrap();
    p.keyboard(false, "write", None).unwrap();
    p.keyboard(true, "all", None).unwrap();
    assert!(allowed(&p).contains(&"write".to_owned()));
    assert_eq!(p.view("editor", true)["denied"], Value::Array(vec![]));
}

#[test]
fn deny_all_switches_every_capability_off_even_what_a_client_held() {
    let mut p = Policy::default();
    p.keyboard(true, "all", None).unwrap();
    p.keyboard(true, "run", Some("editor")).unwrap();
    let said = p.keyboard(false, "all", None).unwrap();
    assert!(said.contains("off"), "{said}");
    assert!(allowed(&p).is_empty());
    assert_eq!(p.view("editor", true)["own"], Value::Array(vec![]));
    assert_eq!(
        p.view("editor", true)["denied"].as_array().unwrap().len(),
        ALL.len()
    );
    assert!(p.saved().is_empty());
    assert!(p
        .status()
        .contains(&format!("{0} of {0} capabilities are off", ALL.len())));
}

#[test]
fn denying_one_capability_ends_all_and_keeps_the_rest_on_by_name() {
    let mut p = Policy::default();
    p.keyboard(true, "all", None).unwrap();
    p.keyboard(false, "tools", None).unwrap();
    let on = allowed(&p);
    assert!(!on.contains(&"tools".to_owned()));
    assert_eq!(on.len(), ALL.len() - 1);
    let saved = p.saved();
    assert!(!saved.contains(&"all".to_owned()), "{saved:?}");
    assert!(!saved.contains(&"tools".to_owned()), "{saved:?}");
    assert_eq!(saved.len(), ALL.len() - 1);
    assert!(p.status().contains("1 of"), "{}", p.status());
}

#[test]
fn a_client_can_never_switch_all_on_for_itself() {
    let mut p = Policy::default();
    let before = rev(&p);
    let refused = p.change("editor", "all", true).unwrap_err();
    assert!(refused.contains("/mcp allow all"), "{refused}");
    assert!(refused.contains("keyboard"), "{refused}");
    assert_eq!(rev(&p), before);
    assert_eq!(p.view("editor", true)["own"], Value::Array(vec![]));
    assert!(allowed(&p).is_empty());
    assert!(p.change("editor", "all", false).is_err());
}

#[test]
fn all_is_the_whole_sessions_and_never_one_clients() {
    let mut p = Policy::default();
    let before = rev(&p);
    let refused = p.keyboard(true, "all", Some("editor")).unwrap_err();
    assert!(refused.contains("/mcp allow all"), "{refused}");
    assert!(p.keyboard(false, "all", Some("editor")).is_err());
    assert_eq!(rev(&p), before);
    assert_eq!(p.view("editor", true)["own"], Value::Array(vec![]));
}

#[test]
fn a_locked_session_still_refuses_a_client_and_the_keyboard_still_allows_all() {
    let mut p = Policy::default();
    p.lock(true);
    assert!(p.change("editor", "all", true).is_err());
    assert!(p.keyboard(true, "all", None).is_ok());
    assert_eq!(p.saved(), ["all"]);
}

#[test]
fn restoring_all_from_the_config_is_all_and_covers_later_capabilities() {
    let mut p = Policy::default();
    p.restore(&["all".to_owned()]);
    assert_eq!(p.saved(), ["all"]);
    assert_eq!(allowed(&p).len(), ALL.len());
    assert_eq!(p.view("editor", true)["all"], Value::Bool(true));
    assert!(p.status().contains("nothing is off"), "{}", p.status());
    assert!(p.status().contains("added later"), "{}", p.status());
}

#[test]
fn restoring_names_without_all_is_not_all() {
    let mut p = Policy::default();
    p.restore(&["write".to_owned()]);
    assert_eq!(p.saved(), ["write"]);
    assert_eq!(p.view("editor", true)["all"], Value::Bool(false));
}

#[test]
fn status_says_what_is_off_and_nothing_when_everything_is_on() {
    let mut p = Policy::default();
    let line = off_line(&p);
    assert!(
        line.contains(&format!("{0} of {0}", ALL.len())),
        "{}",
        p.status()
    );
    p.keyboard(true, "write", None).unwrap();
    let line = off_line(&p);
    assert!(
        line.contains(&format!("{} of {}", ALL.len() - 1, ALL.len())),
        "{line}"
    );
    assert!(line.contains("gates"), "{line}");
    assert!(!line.contains("write"), "{line}");
    p.keyboard(true, "all", None).unwrap();
    assert!(p.status().contains("nothing is off"), "{}", p.status());
    assert!(
        !p.status().contains("capabilities are off"),
        "{}",
        p.status()
    );
}

#[test]
fn status_says_all_is_on_and_when_the_list_is_only_by_name() {
    let mut p = Policy::default();
    p.keyboard(true, "all", None).unwrap();
    assert!(p.status().contains("all: on"), "{}", p.status());
    p.keyboard(false, "all", None).unwrap();
    assert!(p.status().contains("all: off"), "{}", p.status());
}

#[test]
fn allow_all_with_no_depot_fleet_still_works_and_says_the_depot_tools_wait_for_one() {
    let mut p = Policy::default();
    p.report(&[], &[], false);
    let said = p.keyboard(true, "all", None).unwrap();
    assert!(said.contains("depot"), "{said}");
    assert!(allowed(&p).contains(&"depot-control".to_owned()));
}

#[test]
fn the_config_accepts_all_and_still_refuses_a_name_that_is_not_a_capability() {
    let mut config = Config::default();
    config.control.mcp_allow = vec!["all".into()];
    assert!(config
        .problems()
        .iter()
        .all(|(path, _)| path != "control.mcp_allow"));
    config.control.mcp_allow = vec!["alll".into()];
    let problems = config.problems();
    let (_, said) = problems
        .iter()
        .find(|(path, _)| path == "control.mcp_allow")
        .unwrap();
    assert!(said.contains("alll") && said.contains("all,"), "{said}");
}

#[test]
fn a_refused_unknown_capability_names_all_among_the_choices() {
    let mut p = Policy::default();
    let said = p.keyboard(true, "rnu", None).unwrap_err();
    assert!(said.contains("They are: all, write"), "{said}");
}
