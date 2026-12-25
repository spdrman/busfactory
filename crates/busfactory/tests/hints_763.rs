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

#[test]
fn every_command_and_flag_a_source_file_tells_the_user_to_use_exists() {
    let home = xdg_temp();
    let top_help = help(home.path(), &[]);
    let top = subcommands(&top_help);
    let hint = Regex::new(
        r"(?:busfactory )?\b([a-z][a-z-]*) ([a-z][a-z-]*)(?:(?: <[^>\n]*>| \{[^}\n]*\}| [A-Z][A-Z_-]*){0,2} (--[a-z][a-z0-9-]*))?",
    )
    .unwrap();
    let mut helps: BTreeMap<Vec<String>, String> = BTreeMap::new();
    let mut wrong = BTreeSet::new();
    let english = ["about", "open", "that", "the", "to", "it", "started"];
    for file in sources() {
        let text = std::fs::read_to_string(&file).unwrap();
        for c in hint.captures_iter(&text) {
            let whole = c.get(0).unwrap().as_str();
            let (group, action) = (&c[1], &c[2]);
            if !top.contains(group) {
                continue;
            }
            let group_help = helps
                .entry(vec![group.to_owned()])
                .or_insert_with(|| help(home.path(), &[group]))
                .clone();
            let actions = subcommands(&group_help);
            let named = whole.starts_with("busfactory ");
            if actions.is_empty() || !actions.contains(action) {
                if named && !actions.is_empty() && !english.contains(&action) {
                    wrong.insert(format!("busfactory {group} {action}  ({})", file.display()));
                }
                continue;
            }
            if let Some(flag) = c.get(3) {
                let own = helps
                    .entry(vec![group.to_owned(), action.to_owned()])
                    .or_insert_with(|| help(home.path(), &[group, action]));
                if !own.contains(flag.as_str()) && !top_help.contains(flag.as_str()) {
                    wrong.insert(format!(
                        "{group} {action} has no {}  ({})",
                        flag.as_str(),
                        file.display()
                    ));
                }
            }
        }
    }
    assert!(wrong.is_empty(), "{wrong:#?}");
}
