//! #425: nothing builds, installs or documents an `aibus` command. The crate names, the `.aibus`
//! directory, `AIBUS_*` and the wire formats keep the old name on purpose.

use std::fs;
use std::path::{Path, PathBuf};

use regex::Regex;

fn root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../..")
}

fn files(path: &Path, out: &mut Vec<PathBuf>) {
    if path.is_file() {
        out.push(path.to_owned());
        return;
    }
    for e in fs::read_dir(path).into_iter().flatten().flatten() {
        let name = e.file_name();
        // Spikes are dated records; build output is not ours.
        if !["spikes", "target", "node_modules"]
            .iter()
            .any(|s| name == *s)
        {
            files(&e.path(), out);
        }
    }
}

#[test]
fn the_package_builds_busfactory_and_no_aibus_binary() {
    let manifest: toml::Value = fs::read_to_string(root().join("crates/aibus/Cargo.toml"))
        .unwrap()
        .parse()
        .unwrap();
    let bins: Vec<&str> = manifest
        .get("bin")
        .and_then(|b| b.as_array())
        .map(|b| b.iter().filter_map(|t| t["name"].as_str()).collect())
        .unwrap_or_default();
    assert_eq!(bins, ["busfactory"]);
    assert!(
        !root().join("crates/aibus/src/bin").exists(),
        "a second binary target"
    );
}

#[test]
fn no_text_tells_anyone_to_run_aibus_or_installs_it() {
    let subs = "run|agent|skill|account|session|sessions|handoff|ledger|memory|workflow|runs|extensions|init|schedule|config|mcp|doctor|completions|version|demo";
    // `aibus <subcommand or flag>`, with the word before it kept to tell prose ("a live aibus
    // session") apart. Inside backticks it is a command whatever comes before.
    let command = Regex::new(&format!(
        r#"(?:^|([A-Za-z]+) )?([^A-Za-z0-9_.\-\n])?\baibus(?:\.exe)?"?[ \t]+(?:((?:{subs})\b)(?:[ \t]+([a-z]+))?|--?[a-z])"#
    ))
    .unwrap();
    // The binary as a file, a release artifact or a client's `command`.
    let artifact = Regex::new(
        r#"(?:release|debug|bin|\$dir|\$AIBUS_INSTALL_DIR)/"?aibus(?:\.exe)?(?:[^A-Za-z0-9_./-]|$)|aibus-(?:<target>|\$|aarch64-(?:apple|unknown)|x86_64-|\*)|aibus\.cdx|aibus\.exe|aibus\.rb|"command": ?"aibus"|CARGO_BIN_EXE_aibus(?:[^-]|$)"#,
    )
    .unwrap();
    // A line the server strips from files it wrote earlier: a file format, not a command.
    let kept = "written through aibus mcp";

    let mut all = Vec::new();
    for p in [
        "README.md",
        "install.sh",
        "install.ps1",
        "Cargo.toml",
        "docs",
        "examples",
        "packaging",
        "Formula",
        "tools",
        "tests/installers",
        ".github",
        "benches",
        "crates",
    ] {
        files(&root().join(p), &mut all);
    }
    let me = Path::new(file!()).file_name().unwrap();
    let mut hits = Vec::new();
    for f in all.iter().filter(|f| f.file_name() != Some(me)) {
        let Ok(text) = fs::read_to_string(f) else {
            continue;
        };
        for (n, line) in text.lines().enumerate() {
            // `-p aibus` is the package, which keeps its name.
            let line = line.replace(kept, "").replace("-p aibus", "-p");
            let is_command = command.captures_iter(&line).any(|c| {
                let quoted = c.get(2).is_some_and(|q| q.as_str() == "`");
                let article = !quoted
                    && c.get(1).is_some_and(|w| {
                        [
                            "a",
                            "an",
                            "the",
                            "The",
                            "this",
                            "live",
                            "interactive",
                            "other",
                            "your",
                            "of",
                            "to",
                            "no",
                            "two",
                            "another",
                            "same",
                            "one",
                            "that",
                            "each",
                        ]
                        .contains(&w.as_str())
                    });
                // "aibus runs it" is a sentence; `aibus runs list` is a command.
                let verb = c.get(3).is_some_and(|s| s.as_str() == "runs")
                    && !c.get(4).is_some_and(|s| {
                        ["list", "inspect", "replay", "compare", "repro", "rerun"]
                            .contains(&s.as_str())
                    });
                !article && !verb
            });
            if is_command || artifact.is_match(&line) {
                hits.push(format!(
                    "{}:{}: {}",
                    f.strip_prefix(root()).unwrap().display(),
                    n + 1,
                    line.trim()
                ));
            }
        }
    }
    assert!(
        hits.is_empty(),
        "{} lines still name the aibus command:\n{}",
        hits.len(),
        hits.join("\n")
    );
}
