//! `busfactory driver stats <name>` and `busfactory driver eval <name>` (H1.5): what the index knows about an
//! driver's past runs, and a directory of prompt plus `done_when` cases run against it.
//!
//! Both print counts, case names and exit codes. Neither prints anything a run said, so the lines
//! are safe to paste into a prompt.

use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

use busfactory_core::persist::paths::project_dir;
use busfactory_core::{BusfactoryError, DriverName};
use serde_json::json;
use sha2::{Digest, Sha256};

use crate::cli::Global;
use crate::driver_cmd::Env;
use crate::session_cmd;

fn known(env: &Env, g: &Global, name: &str) -> Result<DriverName, BusfactoryError> {
    let wanted = DriverName::new(name).map_err(|e| BusfactoryError::Usage(e.to_string()))?;
    if env.discover(g)?.drivers.contains_key(&wanted) {
        Ok(wanted)
    } else {
        Err(BusfactoryError::UnknownDriver(name.to_owned()))
    }
}

/// `driver stats`: the newest `last` shifts of the driver, by status, with turns and cost.
pub fn stats(env: &Env, g: &Global, name: &str, last: u32) -> Result<u8, BusfactoryError> {
    let name = known(env, g, name)?;
    let index = session_cmd::index(&env.paths, false)?;
    let s = index.driver_stats(name.as_str(), last)?;
    if g.json {
        println!(
            "{}",
            json!({
                "driver": name.as_str(), "shifts": s.shifts, "completed": s.completed, "partial": s.partial,
                "failed": s.failed, "other": s.shifts - s.completed - s.partial - s.failed,
                "turns": s.turns, "cost_usd": s.cost_usd,
            })
        );
    } else {
        println!(
            "{name}: {} shifts: {} completed, {} partial, {} failed; {} turns, ${:.4}",
            s.shifts, s.completed, s.partial, s.failed, s.turns, s.cost_usd
        );
    }
    Ok(0)
}

/// One case: `prompt`, the `done_when` command that decides it, and optionally a RON `script` for
/// the fake provider (a path relative to the case file). Without a script the run uses whatever
/// account the configuration picks.
struct Case {
    name: String,
    prompt: String,
    done_when: String,
    script: Option<PathBuf>,
}

fn load_cases(dir: &Path) -> Result<(Vec<Case>, String), BusfactoryError> {
    let mut digest = Sha256::new();
    let mut files: Vec<PathBuf> = fs::read_dir(dir)
        .map_err(|e| BusfactoryError::Usage(format!("{}: {e}", dir.display())))?
        .flatten()
        .map(|e| e.path())
        .filter(|p| p.extension().is_some_and(|x| x == "toml"))
        .collect();
    files.sort();
    let mut cases = Vec::new();
    for f in files {
        let bad = |why: &str| BusfactoryError::Usage(format!("{}: {why}", f.display()));
        let source = fs::read_to_string(&f)?;
        digest.update((source.len() as u64).to_le_bytes());
        digest.update(source.as_bytes());
        let table: toml::Table = source.parse().map_err(|e| bad(&format!("{e}")))?;
        let text = |k: &str| table.get(k).and_then(|v| v.as_str()).map(str::to_owned);
        cases.push(Case {
            name: f
                .file_stem()
                .map_or_else(String::new, |s| s.to_string_lossy().into_owned()),
            prompt: text("prompt")
                .filter(|p| !p.trim().is_empty())
                .ok_or_else(|| bad("needs a prompt"))?,
            done_when: text("done_when")
                .filter(|p| !p.trim().is_empty())
                .ok_or_else(|| bad("needs a done_when"))?,
            script: text("script").map(|s| f.parent().unwrap_or(dir).join(s)),
        });
        if let Some(script) = cases.last().and_then(|c| c.script.as_ref()) {
            let kept = fs::read(script).unwrap_or_default();
            digest.update((kept.len() as u64).to_le_bytes());
            digest.update(kept);
        }
    }
    if cases.is_empty() {
        return Err(BusfactoryError::Usage(format!(
            "no *.toml cases in {}",
            dir.display()
        )));
    }
    Ok((cases, format!("{:x}", digest.finalize())))
}

fn sorted_json(v: &serde_json::Value) -> String {
    fn order(v: &serde_json::Value) -> serde_json::Value {
        match v {
            serde_json::Value::Object(m) => serde_json::Value::Object(
                m.iter()
                    .collect::<std::collections::BTreeMap<_, _>>()
                    .into_iter()
                    .map(|(k, v)| (k.clone(), order(v)))
                    .collect(),
            ),
            serde_json::Value::Array(a) => serde_json::Value::Array(a.iter().map(order).collect()),
            other => other.clone(),
        }
    }
    order(v).to_string()
}

/// The exit code of `cmd`, or `None` when it did not start or ran past `limit` (it is killed then).
fn exit_within(mut cmd: Command, limit: Duration) -> Option<i32> {
    let mut child = cmd
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .ok()?;
    let start = Instant::now();
    loop {
        match child.try_wait() {
            Ok(Some(status)) => return Some(status.code().unwrap_or(-1)),
            Ok(None) if start.elapsed() < limit => std::thread::sleep(Duration::from_millis(50)),
            _ => {
                let _ = child.kill();
                let _ = child.wait();
                return None;
            }
        }
    }
}

/// `driver eval`: each case is one `busfactory run --driver <name>`, then its `done_when` in the project
/// directory; the case passes when both exit 0. The scorecard names every case. Exit 1 when any
/// case fails.
pub fn eval(
    env: &Env,
    g: &Global,
    name: &str,
    cases: Option<&Path>,
    timeout_secs: u64,
    plan: bool,
    expect: Option<&str>,
) -> Result<u8, BusfactoryError> {
    let wanted = DriverName::new(name).map_err(|e| BusfactoryError::Usage(e.to_string()))?;
    let def = env
        .discover(g)?
        .drivers
        .get(&wanted)
        .cloned()
        .ok_or_else(|| BusfactoryError::UnknownDriver(name.to_owned()))?;
    let name = wanted;
    let dir = cases.map_or_else(
        || project_dir(&env.cwd).join("evals").join(name.as_str()),
        |c| env.cwd.join(c),
    );
    let (cases, cases_sha) = load_cases(&dir)?;
    let definition = busfactory_core::driver::def::to_json(&def);
    let scope = match &def.source.scope {
        busfactory_core::driver::Scope::Project => "project",
        busfactory_core::driver::Scope::User => "user",
        busfactory_core::driver::Scope::Extra(_) => "extra_dirs",
        busfactory_core::driver::Scope::Builtin => "built-in",
        busfactory_core::driver::Scope::Cli => "inline",
    };
    let sha = |parts: &[&[u8]]| {
        let mut hasher = Sha256::new();
        for part in parts {
            hasher.update((part.len() as u64).to_le_bytes());
            hasher.update(part);
        }
        format!("{:x}", hasher.finalize())
    };
    let read = |path: PathBuf| fs::read(path).unwrap_or_default();
    let config_file = env.paths.config_file();
    let settings_file = project_dir(&env.cwd).join("settings.toml");
    let fingerprint = format!(
        "config={};driver={};cases={}",
        sha(&[
            config_file.to_string_lossy().as_bytes(),
            &read(config_file.clone()),
            &read(settings_file),
        ]),
        sha(&[
            scope.as_bytes(),
            def.source
                .path
                .as_deref()
                .map_or(String::new(), |p| p.display().to_string())
                .as_bytes(),
            sorted_json(&definition).as_bytes(),
        ]),
        cases_sha,
    );
    if plan {
        println!(
            "{}",
            json!({
                "driver": name.as_str(),
                "built_in": def.source.path.is_none(),
                "path": def.source.path,
                "scope": scope,
                "model": definition["model"],
                "max_cost_usd": definition["max_cost_usd"],
                "driver_done_when": definition["done_when"],
                "hooks": definition.get("hooks").cloned().unwrap_or(json!({})),
                "cases_dir": dir,
                "cases": cases.iter().map(|c| json!({ "case": c.name, "done_when": c.done_when })).collect::<Vec<_>>(),
                "config": config_file,
                "fingerprint": fingerprint,
            })
        );
        return Ok(0);
    }
    if let Some(expected) = expect {
        let theirs: std::collections::BTreeMap<&str, &str> = expected
            .split(';')
            .filter_map(|part| part.split_once('='))
            .collect();
        let ours: std::collections::BTreeMap<&str, &str> = fingerprint
            .split(';')
            .filter_map(|part| part.split_once('='))
            .collect();
        let changed: Vec<&str> = [
            (
                "config",
                "the config or the project settings (or which config file is read)",
            ),
            (
                "driver",
                "the driver definition (or where it is found, or what trust leaves of it)",
            ),
            ("cases", "the eval cases"),
        ]
        .into_iter()
        .filter(|(key, _)| theirs.get(key) != ours.get(key))
        .map(|(_, what)| what)
        .collect();
        if !changed.is_empty() {
            return Err(BusfactoryError::Usage(format!(
                "changed since you approved: {}. Nothing was run",
                changed.join(", ")
            )));
        }
    }
    let inline = expect.map(|_| json!({ name.as_str(): definition }).to_string());
    let exe = std::env::current_exe()?;
    let limit = Duration::from_secs(timeout_secs);
    let mut rows = Vec::new();
    for c in &cases {
        let mut run = Command::new(&exe);
        run.current_dir(&env.cwd)
            .args(["run", "--json", "--driver", name.as_str()]);
        if let Some(cfg) = &g.config {
            run.arg("--config").arg(cfg);
        }
        if let Some(inline) = &inline {
            run.arg("--drivers").arg(inline);
        }
        if let Some(s) = &c.script {
            run.arg("--script").arg(s);
        }
        run.arg(&c.prompt);
        let run_exit = exit_within(run, limit);
        let mut check = Command::new("sh");
        check.current_dir(&env.cwd).args(["-c", &c.done_when]);
        let done_exit = if run_exit == Some(0) {
            exit_within(check, Duration::from_secs(60))
        } else {
            None
        };
        let reason = match (run_exit, done_exit) {
            (Some(0), Some(0)) => None,
            (Some(0), Some(n)) => Some(format!("done_when exited {n}")),
            (Some(0), None) => Some("done_when did not finish".to_owned()),
            (Some(n), _) => Some(format!("the run exited {n}")),
            (None, _) => Some(format!("the run did not finish in {timeout_secs}s")),
        };
        rows.push(json!({
            "case": c.name, "result": if reason.is_none() { "pass" } else { "fail" },
            "reason": reason, "run_exit": run_exit, "done_when_exit": done_exit,
        }));
    }
    let passed = rows.iter().filter(|r| r["result"] == "pass").count();
    // Bumped when a field of the scorecard is added, removed or changes meaning.
    const SCORECARD_VERSION: &str = "1.0.0";
    let card = json!({
        "scorecard_version": SCORECARD_VERSION,
        "driver": name.as_str(),
        "summary": { "passed": passed, "of": rows.len() },
        "cases": rows,
    });
    if g.json {
        println!("{card}");
    } else {
        println!("eval {name}: {passed} of {} cases passed", rows.len());
        for r in card["cases"].as_array().into_iter().flatten() {
            let why = r["reason"]
                .as_str()
                .map_or(String::new(), |w| format!(": {w}"));
            println!(
                "  {}  {}{why}",
                if r["result"] == "pass" {
                    "pass"
                } else {
                    "FAIL"
                },
                r["case"].as_str().unwrap_or("?")
            );
        }
    }
    Ok(u8::from(passed != rows.len()))
}
