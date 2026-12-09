//! #318: the shipped example workflows (build, explore, fix, review) run from the command line
//! through the scheduler host. The model is the scripted fake, so this says the files run, gate and
//! journal as written. It says nothing about what a real provider would answer.
#![cfg(unix)]

mod common;

use std::fs;
use std::path::{Path, PathBuf};
use std::process::Output;

use busfactory_testkit::xdg_temp;
use common::{command, ndjson, stderr};

/// `workflow run <name>` on the file under `crates/busfactory-core/assets/workflows`, with a model that answers
/// `texts` in the order runs ask.
fn run(home: &Path, name: &str, texts: &[&str]) -> Output {
    let shipped = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../crates/busfactory-core/assets/workflows")
        .join(format!("{name}.toml"));
    let dir = home.join("proj/.busfactory/workflows");
    fs::create_dir_all(&dir).unwrap();
    fs::copy(shipped, dir.join(format!("{name}.toml"))).unwrap();
    let script: Vec<String> = texts
        .iter()
        .map(|t| format!("Text({t:?}), Stop(EndTurn)"))
        .collect();
    let file = home.join("s.ron");
    fs::write(&file, format!("[{}]", script.join(", "))).unwrap();
    command(home)
        .args(["--json", "workflow", "run", name, "the task", "--script"])
        .arg(&file)
        .output()
        .unwrap()
}

fn agents(out: &Output) -> Vec<String> {
    ndjson(out)
        .iter()
        .filter(|l| l["type"] == "RunStarted")
        .map(|l| l["agent"].as_str().unwrap().to_owned())
        .collect()
}

/// How many steps of the journaled run kept an output.
fn outputs(dir: &Path) -> usize {
    let mut n = 0;
    for e in fs::read_dir(dir).into_iter().flatten().flatten() {
        let p: PathBuf = e.path();
        if p.is_dir() {
            n += outputs(&p);
        } else if p.to_string_lossy().contains("workflow-runs")
            && e.file_name().to_string_lossy().starts_with("out-")
        {
            n += 1;
        }
    }
    n
}

#[test]
fn the_four_example_workflows_run_to_the_end_318() {
    for (name, steps) in [
        ("build", &["plan", "general", "general"][..]),
        ("explore", &["search", "grep", "plan"]),
        ("fix", &["explore", "plan", "general", "general"]),
        ("review", &["explore", "plan"]),
    ] {
        let home = xdg_temp();
        let mut texts = vec!["RISK: LOW"; steps.len()];
        texts.push("done");
        let out = run(home.path(), name, &texts);
        assert_eq!(out.status.code(), Some(0), "{name}: {}", stderr(&out));
        let mut want = vec!["lead"];
        want.extend(steps);
        assert_eq!(agents(&out), want, "{name}: {}", stderr(&out));
        assert_eq!(outputs(home.path()), steps.len(), "{name}");
    }
}

#[test]
fn the_fix_workflow_stops_at_its_gate_on_a_high_risk_318() {
    let home = xdg_temp();
    let out = run(
        home.path(),
        "fix",
        &["found it", "RISK: HIGH", "stopped", "stopped"],
    );
    let ran = agents(&out);
    assert_eq!(ran, ["lead", "explore", "plan"], "{}", stderr(&out));
}
