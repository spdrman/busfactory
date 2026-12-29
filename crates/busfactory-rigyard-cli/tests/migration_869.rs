mod common;

use std::fs;
use std::path::PathBuf;

use common::*;

fn docs(path: &str) -> String {
    let file = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("../../docs/rigyard")
        .join(path);
    fs::read_to_string(&file).unwrap_or_else(|e| panic!("{} is missing: {e}", file.display()))
}

fn depot_cli_map() -> Vec<(String, String, String)> {
    docs("ry-13/depot-map.csv")
        .lines()
        .skip(1)
        .filter_map(|line| {
            let mut fields = line.splitn(5, ',');
            (fields.next()? == "cli").then(|| {
                (
                    fields.next().unwrap().to_string(),
                    fields.next().unwrap().to_string(),
                    fields.next().unwrap().to_string(),
                )
            })
        })
        .collect()
}

fn rehearsed(text: &str, block: &str) -> Vec<Vec<String>> {
    let marker = format!("<!-- rehearsed:{block} -->");
    let after = text
        .split_once(&marker)
        .unwrap_or_else(|| panic!("migration.md has no block {block}"))
        .1;
    after
        .lines()
        .skip_while(|line| !line.starts_with("```"))
        .skip(1)
        .take_while(|line| !line.starts_with("```"))
        .map(|line| {
            let mut words = line.split_whitespace().map(str::to_string);
            assert_eq!(words.next().as_deref(), Some("rigyard"), "{line}");
            words.collect()
        })
        .collect()
}

#[test]
fn the_migration_page_names_every_depot_action_and_the_rigyard_words_answer_869() {
    let page = docs("ry-17/migration.md");
    let rig = Rig::new();
    let map = depot_cli_map();
    assert_eq!(map.iter().filter(|(old, _, _)| old != "-").count(), 30);
    for (old, new, status) in &map {
        if old != "-" {
            assert!(
                page.contains(&format!("`busfactory depot {old}`")),
                "migration.md does not say what happens to busfactory depot {old}"
            );
        }
        if new != "-" {
            let mut args: Vec<&str> = new.split_whitespace().collect();
            args.push("--help");
            let out = rig.run(&args);
            assert_eq!(code_of(&out), 0, "rigyard {new} --help: {}", dump(&out));
            assert!(
                page.contains(&format!("`rigyard {new}`")),
                "migration.md does not name rigyard {new}"
            );
        } else {
            assert!(
                ["dropped", "deferred"].contains(&status.as_str()),
                "{old}: {status}"
            );
            let out = rig.run(&[old.as_str()]);
            assert_eq!(code_of(&out), 220, "rigyard {old}: {}", dump(&out));
        }
    }
}

#[test]
fn the_first_job_of_the_migration_page_runs_as_written_869() {
    let page = docs("ry-17/migration.md");
    let rig = Rig::new();
    let lines = rehearsed(&page, "first-job");
    assert!(lines.len() >= 5, "{lines:?}");
    for line in &lines {
        let args: Vec<&str> = line.iter().map(String::as_str).collect();
        let out = rig.run(&args);
        println!(
            "REHEARSED rigyard {}: exit {}",
            line.join(" "),
            code_of(&out)
        );
        assert_eq!(
            code_of(&out),
            0,
            "rigyard {}: {}",
            line.join(" "),
            dump(&out)
        );
    }
    let jobs = rig.json(&["list"]);
    let jobs = jobs.as_array().unwrap();
    assert_eq!(jobs.len(), 1, "{jobs:?}");
    assert_eq!(jobs[0]["state"], "succeeded", "{jobs:?}");
    assert_eq!(rig.json(&["hosts"])[0]["slots_limit"], 2);
}

#[test]
fn going_back_as_the_migration_page_says_leaves_no_routing_behind_869() {
    let page = docs("ry-17/migration.md");
    let mut rig = Rig::new();
    let real = rig.dir("real");
    script(&real, "cargo", "echo cargo\n");
    rig.path = format!("{}:{}", real.display(), SYSTEM_PATH);
    let shims = rig.dir("shims");
    let shell_rc = rig.dir("home").join(".zshrc");
    fs::write(&shell_rc, "export EDITOR=vi\n").unwrap();
    let before = sha256_of(&shell_rc);
    let fill = |word: &String| {
        word.replace("SHIM_DIR", shims.to_str().unwrap())
            .replace("SHELL_RC", shell_rc.to_str().unwrap())
    };
    for line in rehearsed(&page, "try-routing") {
        let args: Vec<String> = line.iter().map(fill).collect();
        let args: Vec<&str> = args.iter().map(String::as_str).collect();
        let out = rig.run(&args);
        assert_eq!(
            code_of(&out),
            0,
            "rigyard {}: {}",
            line.join(" "),
            dump(&out)
        );
    }
    assert_eq!(rig.json(&["route", "status"])["installed"], true);
    assert_ne!(sha256_of(&shell_rc), before);
    for line in rehearsed(&page, "go-back") {
        let args: Vec<&str> = line.iter().map(String::as_str).collect();
        let out = rig.run(&args);
        println!(
            "REHEARSED rigyard {}: exit {}",
            line.join(" "),
            code_of(&out)
        );
        assert_eq!(
            code_of(&out),
            0,
            "rigyard {}: {}",
            line.join(" "),
            dump(&out)
        );
    }
    assert_eq!(rig.json(&["route", "status"])["installed"], false);
    assert_eq!(sha256_of(&shell_rc), before);
}
