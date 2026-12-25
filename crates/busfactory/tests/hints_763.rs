mod common;

use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};

use busfactory_testkit::xdg_temp;
use common::busfactory;
use regex::Regex;

fn sources() -> Vec<PathBuf> {
    fn walk(dir: &Path, out: &mut Vec<PathBuf>) {
        for entry in std::fs::read_dir(dir).unwrap().flatten() {
            let path = entry.path();
            if path.is_dir() {
                walk(&path, out);
            } else if path.extension().is_some_and(|e| e == "rs") {
                out.push(path);
            }
        }
    }
    let mut files = Vec::new();
    for krate in std::fs::read_dir(Path::new(env!("CARGO_MANIFEST_DIR")).join("..")).unwrap() {
        let src = krate.unwrap().path().join("src");
        if src.is_dir() {
            walk(&src, &mut files);
        }
    }
    files
}

fn help(home: &Path, path: &[&str]) -> String {
    let mut args = path.to_vec();
    args.push("--help");
    String::from_utf8(busfactory(home, &args).stdout).unwrap()
}

fn subcommands(help: &str) -> BTreeSet<String> {
    help.split("\nCommands:\n")
        .nth(1)
        .and_then(|rest| rest.split("\n\n").next())
        .into_iter()
        .flat_map(str::lines)
        .filter_map(|l| l.split_whitespace().next())
        .map(str::to_owned)
        .collect()
}

const FLAG: &str = r"(?:(?: <[^>\n]*>| \{[^}\n]*\}| [A-Z][A-Z_-]*){0,2} (--[a-z][a-z0-9-]*))?";

fn mentions(text: &str) -> Vec<(String, String, Option<String>, bool)> {
    let named = Regex::new(&format!(
        r"\bbusfactory ([a-z][a-z-]*) ([a-z][a-z-]*){FLAG}"
    ))
    .unwrap();
    let loose = Regex::new(&format!(r"\b([a-z][a-z-]*) ([a-z][a-z-]*){FLAG}")).unwrap();
    [(named, true), (loose, false)]
        .into_iter()
        .flat_map(|(pattern, named)| {
            pattern
                .captures_iter(text)
                .map(|c| {
                    (
                        c[1].to_owned(),
                        c[2].to_owned(),
                        c.get(3).map(|f| f.as_str().to_owned()),
                        named,
                    )
                })
                .collect::<Vec<_>>()
        })
        .collect()
}

#[test]
fn the_search_finds_the_command_in_the_message_the_route_hint_used_to_be() {
    let old =
        "stop {} runs on busfactory only: run it with busfactory route journey {name} <input>";
    assert!(
        mentions(old)
            .iter()
            .any(|(group, action, _, named)| group == "route" && action == "journey" && *named),
        "{:?}",
        mentions(old)
    );
    let flagged = "check `busfactory session resume --shift <run>` first";
    assert!(
        mentions(flagged)
            .iter()
            .any(|(g, a, f, _)| g == "session" && a == "resume" && f.as_deref() == Some("--shift")),
        "{:?}",
        mentions(flagged)
    );
}

#[test]
fn every_command_and_flag_a_source_file_tells_the_user_to_use_exists() {
    let home = xdg_temp();
    let top_help = help(home.path(), &[]);
    let top = subcommands(&top_help);
    let mut helps: BTreeMap<Vec<String>, String> = BTreeMap::new();
    let mut wrong = BTreeSet::new();
    let english = [
        "about",
        "open",
        "that",
        "the",
        "to",
        "it",
        "started",
        "files",
        "a",
        "as",
        "passengers",
        "may",
        "went",
    ];
    for file in sources() {
        let text = std::fs::read_to_string(&file).unwrap();
        for (group, action, flag, named) in mentions(&text) {
            if !top.contains(&group) {
                continue;
            }
            let group_help = helps
                .entry(vec![group.clone()])
                .or_insert_with(|| help(home.path(), &[&group]))
                .clone();
            let actions = subcommands(&group_help);
            if actions.is_empty() || !actions.contains(&action) {
                if named && !actions.is_empty() && !english.contains(&action.as_str()) {
                    wrong.insert(format!("busfactory {group} {action}  ({})", file.display()));
                }
                continue;
            }
            if let Some(flag) = flag {
                let own = helps
                    .entry(vec![group.clone(), action.clone()])
                    .or_insert_with(|| help(home.path(), &[&group, &action]));
                if !own.contains(&flag) && !top_help.contains(&flag) {
                    wrong.insert(format!(
                        "{group} {action} has no {flag}  ({})",
                        file.display()
                    ));
                }
            }
        }
    }
    assert!(wrong.is_empty(), "{wrong:#?}");
}
