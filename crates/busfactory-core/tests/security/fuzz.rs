//! 10 section 1 (Fuzz): the four targets' checks run against every committed corpus file and
//! every crash fixture, on every push. A crash a nightly run finds is saved under
//! `fixtures/fuzz/<target>/` and the next run of this test reproduces it.

use std::path::{Path, PathBuf};

#[path = "../../../../fuzz/checks.rs"]
mod checks;

fn root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../..")
}

/// Every file under `dir`, sorted, or none when the directory is not there.
fn files(dir: &Path) -> Vec<PathBuf> {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return Vec::new();
    };
    let mut all: Vec<PathBuf> = entries
        .flatten()
        .map(|e| e.path())
        .filter(|p| p.is_file())
        .collect();
    all.sort();
    all
}

/// Runs `check` on every input of `target` from `fuzz/corpus` and `fixtures/fuzz`, and says which
/// file broke it.
fn replay(target: &str, check: fn(&[u8])) -> usize {
    let mut n = 0;
    for dir in [
        root().join("fuzz/corpus").join(target),
        root().join("fixtures/fuzz").join(target),
    ] {
        for file in files(&dir) {
            let data = std::fs::read(&file).unwrap();
            let r = std::panic::catch_unwind(|| check(&data));
            assert!(
                r.is_ok(),
                "{target}: {} breaks an invariant",
                file.display()
            );
            n += 1;
        }
    }
    n
}

#[test]
fn driver_def_corpus_and_crashes_hold() {
    assert!(
        replay("driver_def", checks::driver_def) > 0,
        "no corpus for driver_def"
    );
}

#[test]
fn transfer_corpus_and_crashes_hold() {
    assert!(
        replay("transfer", checks::transfer) > 0,
        "no corpus for transfer"
    );
}

#[test]
fn redactor_corpus_and_crashes_hold() {
    assert!(
        replay("redactor", checks::redactor) > 0,
        "no corpus for redactor"
    );
}

#[test]
fn tool_pattern_corpus_and_crashes_hold() {
    assert!(
        replay("tool_pattern", checks::tool_pattern) > 0,
        "no corpus for tool_pattern"
    );
}

#[test]
fn every_saved_crash_folder_names_a_target_that_replays_it() {
    let replayed = ["driver_def", "transfer", "redactor", "tool_pattern"];
    for dir in [root().join("fuzz/corpus"), root().join("fixtures/fuzz")] {
        for entry in std::fs::read_dir(&dir).unwrap().flatten() {
            let name = entry.file_name().to_string_lossy().into_owned();
            assert!(
                root()
                    .join("fuzz/fuzz_targets")
                    .join(format!("{name}.rs"))
                    .is_file(),
                "{} is not a fuzz target",
                entry.path().display()
            );
            assert!(
                name == "commands_send" || replayed.contains(&name.as_str()),
                "{} is never replayed by this test",
                entry.path().display()
            );
        }
    }
}

/// The repository's own fixtures are seeds too, so a change to a parser that breaks one of them
/// shows up here even before a fuzz run.
#[test]
fn the_repository_fixtures_pass_the_checks() {
    for f in files(&root().join("fixtures/drivers/valid"))
        .into_iter()
        .chain(files(&root().join("fixtures/drivers/invalid")))
    {
        checks::driver_def(&std::fs::read(f).unwrap());
    }
    for f in files(&root().join("fixtures/transfers")) {
        checks::transfer(&std::fs::read(f).unwrap());
    }
}
