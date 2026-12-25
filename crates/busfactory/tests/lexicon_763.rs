mod common;

use std::collections::BTreeSet;
use std::path::Path;

use busfactory_testkit::xdg_temp;
use common::busfactory;
use regex::Regex;

fn spans() -> Vec<String> {
    let page = std::fs::read_to_string(
        Path::new(env!("CARGO_MANIFEST_DIR")).join("../../docs/LEXICON.md"),
    )
    .unwrap();
    let fences = Regex::new(r"(?s)```.*?```").unwrap();
    let page = fences.replace_all(&page, "");
    let spans = Regex::new(r"`([^`\n]+)`").unwrap();
    let all: BTreeSet<String> = spans
        .captures_iter(&page)
        .map(|c| c[1].to_owned())
        .collect();
    all.into_iter().collect()
}

fn command_paths(span: &str) -> Vec<(Vec<String>, Vec<String>)> {
    let Some(start) = span.find("busfactory ") else {
        return Vec::new();
    };
    let word = Regex::new(r"^[a-z][a-z0-9-]*(\|[a-z][a-z0-9-]*)*$").unwrap();
    let mut words: Vec<Vec<String>> = Vec::new();
    let mut flags = Vec::new();
    let mut in_words = true;
    for token in span[start + "busfactory ".len()..].split_whitespace() {
        if token == "--" {
            break;
        }
        if in_words && word.is_match(token) {
            words.push(token.split('|').map(str::to_owned).collect());
        } else {
            in_words = false;
            if token.starts_with("--") {
                flags.push(token.to_owned());
            }
        }
    }
    if words.is_empty() {
        return Vec::new();
    }
    let mut paths: Vec<Vec<String>> = vec![Vec::new()];
    for alternatives in words {
        paths = paths
            .iter()
            .flat_map(|p| {
                alternatives.iter().map(|a| {
                    let mut next = p.clone();
                    next.push(a.clone());
                    next
                })
            })
            .collect();
    }
    paths.into_iter().map(|p| (p, flags.clone())).collect()
}

fn help(args: &[String]) -> (bool, String) {
    let home = xdg_temp();
    let mut full: Vec<&str> = args.iter().map(String::as_str).collect();
    full.push("--help");
    let out = busfactory(home.path(), &full);
    (
        out.status.success(),
        String::from_utf8_lossy(&out.stdout).into_owned(),
    )
}

#[test]
fn every_command_the_lexicon_names_parses_with_its_flags() {
    let mut seen_help = help(&[]).1;
    let mut named = 0;
    for span in spans() {
        for (path, flags) in command_paths(&span) {
            named += 1;
            let (ok, text) = help(&path);
            assert!(
                ok,
                "the lexicon names busfactory {}, which does not parse",
                path.join(" ")
            );
            for flag in flags {
                assert!(
                    text.contains(&flag),
                    "the lexicon names {flag} on busfactory {}, whose help does not have it",
                    path.join(" ")
                );
            }
            seen_help.push_str(&text);
        }
    }
    assert!(named > 20, "only {named} commands found in the lexicon");
    let flag = Regex::new(r"^--[a-z][a-z-]*$").unwrap();
    for span in spans().iter().filter(|s| flag.is_match(s)) {
        assert!(
            seen_help.contains(span.as_str()),
            "the lexicon names {span}, which no command it names has"
        );
    }
}

#[test]
fn every_slash_command_the_lexicon_names_exists() {
    let slash = Regex::new(r"^/([a-z]+)(\s.*)?$").unwrap();
    let registry: BTreeSet<&str> = busfactory_tui::commands::REGISTRY
        .iter()
        .map(|s| s.name)
        .collect();
    let mut named = 0;
    for span in spans() {
        if let Some(c) = slash.captures(&span) {
            named += 1;
            assert!(
                registry.contains(&c[1]),
                "the lexicon names /{}, which is not a slash command",
                &c[1]
            );
        }
    }
    assert!(
        named > 5,
        "only {named} slash commands found in the lexicon"
    );
}

#[test]
fn every_tool_the_lexicon_names_is_in_the_tool_table() {
    let tool = Regex::new(r"^(depot|route|driver|journey|execution|timetable|logbook|transfer|recorded_runs|session|skill|account|memory|config|extension|capability|tool|next_stop|stop_result)(_[a-z]+)*\*?$").unwrap();
    let mut named = 0;
    for span in spans() {
        if tool.is_match(&span) && !span.ends_with("_id") && !span.ends_with("_ids") {
            named += 1;
            assert!(
                busfactory_core::mcp_tools::provides(&span),
                "the lexicon names the tool {span}, which the tool table does not have"
            );
        }
    }
    assert!(named > 15, "only {named} tools found in the lexicon");
}

#[test]
fn every_setting_the_lexicon_names_is_in_a_config() {
    let setting = Regex::new(r"^\[{1,2}([a-z_]+(?:\.[a-z_<>]+)*)\]{1,2}(?:\.([a-z_]+))?$").unwrap();
    let core = toml::Value::try_from(busfactory_core::config::Config::default()).unwrap();
    let depot =
        toml::Value::try_from(busfactory_depot_core::config::DepotConfig::default()).unwrap();
    let mut named = 0;
    for span in spans() {
        let Some(c) = setting.captures(&span) else {
            continue;
        };
        named += 1;
        let mut path: Vec<&str> = c[1]
            .split('.')
            .take_while(|s| !s.starts_with('<'))
            .collect();
        if let Some(key) = c.get(2) {
            path.push(key.as_str());
        }
        let found = |root: &toml::Value| {
            path.iter()
                .try_fold(root, |value, key| value.get(*key))
                .is_some()
        };
        assert!(
            found(&core) || found(&depot),
            "the lexicon names the setting {span}, which no config has"
        );
    }
    assert!(named > 4, "only {named} settings found in the lexicon");
    for span in spans() {
        if span.chars().all(|c| c.is_ascii_uppercase() || c == '_') && span.ends_with("_CONFIG") {
            assert_eq!(span, busfactory_depot_core::config::CONFIG_ENV);
        }
    }
}
