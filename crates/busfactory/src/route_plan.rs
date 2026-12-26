//! `route plan --dry-run`, `route diff`, `route manifest` and `route export` (#283):
//! the compiler from the command line. Nothing here runs a stop or a gate; `export` writes only
//! with the hash of the diff it showed.

use std::io::Read;
use std::path::{Path, PathBuf};

use busfactory_core::route::compile::{compile, plan_hash, plan_refusal};
use busfactory_core::route::manifest::{diff, journey_manifest, Change, JourneyFacts};
use busfactory_core::route::{self, native, validate, Problem, Route};
use busfactory_core::text::strip_ansi;
use busfactory_core::{BusfactoryError, DriverDef, DriverName, Redactor};
use indexmap::IndexMap;
use serde_json::{json, Value};

use crate::cli::Global;

/// The biggest route file or saved plan these commands read.
const MAX_FILE_BYTES: u64 = 1024 * 1024;

/// The file `target` names: a path (it ends in `.toml` or `.json`, has a separator, or is a file
/// in the project), else a route name, looked up as `route run` would. A name also gives the
/// text the lookup read, since a route from a `.busfactory` bundle (#271) has no file of its own.
fn resolve(g: &Global, target: &str) -> Result<(PathBuf, Option<String>), BusfactoryError> {
    let cwd = g.project_dir()?;
    let is_path = target.ends_with(".toml")
        || target.ends_with(".json")
        || target.contains(std::path::MAIN_SEPARATOR)
        || target.contains('/')
        || cwd.join(target).is_file();
    if is_path {
        return Ok((cwd.join(target), None));
    }
    let dirs = route::dirs(&cwd, Some(&g.paths()?.config));
    route::list(&dirs)
        .into_iter()
        .find(|f| f.name == target)
        .map(|f| (f.path, f.text))
        .ok_or_else(|| {
            BusfactoryError::Usage(format!("no route named {target} (busfactory route list)"))
        })
}

/// The text of `path`, refused (a usage error) when it is too big or not UTF-8.
fn read(path: &Path) -> Result<String, BusfactoryError> {
    let bad = |why: String| BusfactoryError::Usage(format!("{}: {why}", path.display()));
    let meta = std::fs::metadata(path).map_err(|e| bad(e.to_string()))?;
    if meta.len() > MAX_FILE_BYTES {
        return Err(bad(format!(
            "{} bytes, the most these commands read is {MAX_FILE_BYTES}",
            meta.len()
        )));
    }
    std::fs::read_to_string(path).map_err(|e| bad(e.to_string()))
}

pub(crate) fn drivers(g: &Global) -> Result<IndexMap<DriverName, DriverDef>, BusfactoryError> {
    Ok(crate::driver_cmd::Env::load(g)?.discover(g)?.drivers)
}

/// Prints what `route validate` would for a route that gets no plan, and gives its exit
/// status.
fn refuse(g: &Global, path: &Path, errors: &[Problem]) -> u8 {
    let row =
        |p: &Problem| json!({"path": path, "stop": p.stop, "field": p.field, "message": p.message});
    if g.json {
        println!(
            "{}",
            json!({"ok": false, "errors": errors.iter().map(row).collect::<Vec<_>>(), "warnings": []})
        );
    } else {
        for p in errors {
            let stop = p.stop.map_or(String::new(), |n| format!("stop {n}: "));
            let field = p
                .field
                .as_deref()
                .map_or(String::new(), |f| format!("{f}: "));
            println!(
                "error: {}: {stop}{field}{}",
                path.display(),
                strip_ansi(&p.message)
            );
        }
    }
    // As `route validate` exits for errors.
    12
}

/// Compiles `target`. `Err(code)` is a route that got no plan, already reported.
pub(crate) fn plan_of(
    g: &Global,
    target: &str,
    drivers: &IndexMap<DriverName, DriverDef>,
    redactor: &Redactor,
) -> Result<Result<(PathBuf, Route, Value), u8>, BusfactoryError> {
    let (path, listed) = resolve(g, target)?;
    let text = match listed {
        Some(text) => text,
        None => read(&path)?,
    };
    plan_from_text(g, &path, &text, target, drivers, redactor)
}

pub(crate) fn plan_from_text(
    g: &Global,
    path: &Path,
    text: &str,
    target: &str,
    drivers: &IndexMap<DriverName, DriverDef>,
    redactor: &Redactor,
) -> Result<Result<(PathBuf, Route, Value), u8>, BusfactoryError> {
    // A bundled route's path is its bundle, so a name target keeps its own name.
    let stem = if path
        .extension()
        .is_some_and(|x| x == route::bundle::EXTENSION)
    {
        target
    } else {
        path.file_stem().and_then(|s| s.to_str()).unwrap_or("route")
    };
    let roster: Vec<DriverName> = drivers.keys().cloned().collect();
    let checked = validate(text, stem, &roster);
    let wf = match Route::parse(stem, text) {
        Ok(wf) if checked.ok => wf,
        _ => return Ok(Err(refuse(g, path, &checked.errors))),
    };
    match compile(&wf, text, drivers, redactor) {
        Ok(plan) => Ok(Ok((path.to_path_buf(), wf, plan))),
        Err(problems) => Ok(Err(refuse(g, path, &problems))),
    }
}

/// `route plan <target> --dry-run [--locked <plan.json>]`.
pub fn plan(
    g: &Global,
    target: &str,
    dry_run: bool,
    locked: Option<&Path>,
    attached_now: Option<usize>,
    session: Option<&str>,
    redactor: &Redactor,
) -> Result<u8, BusfactoryError> {
    fn print_plan(path: &Path, plan: &Value, unhosted: Option<&str>) {
        let w = &plan["route"];
        let revision = w["revision"]
            .as_str()
            .map(|r| format!("  revision {r}"))
            .unwrap_or_default();
        println!("{}{revision}  ({})", short(&w["name"]), path.display());
        println!("plan_hash {}", short(&plan["plan_hash"]));
        match unhosted {
            Some(why) => println!("runs now: no: {}", strip_ansi(why)),
            None if plan["plan_only_because"].is_null() => println!("runs now: yes, as a chain"),
            None => println!("runs now: yes, on the scheduler (busfactory route run)"),
        }
        println!("\nstops:");
        for s in plan["stops"].as_array().into_iter().flatten() {
            let mode = if s["mode"] == s["mode_requested"] {
                short(&s["mode"])
            } else {
                format!(
                    "{} (asked {})",
                    short(&s["mode"]),
                    short(&s["mode_requested"])
                )
            };
            let parent = s["parent"]
                .as_str()
                .map(|p| format!("  under {p}"))
                .unwrap_or_default();
            println!(
                "  {} {}  driver {}  {}  {mode}{parent}  prompt {}",
                s["n"],
                short(&s["key"]),
                short(&s["driver"]),
                short(&s["runtime"]),
                short(&s["prompt"]["sha256"])
            );
            let inv = &s["invocation"];
            match inv["kind"].as_str() {
                Some("process") => {
                    let argv: Vec<String> = inv["argv"]
                        .as_array()
                        .into_iter()
                        .flatten()
                        .map(short)
                        .collect();
                    println!("      runs: {} {}", short(&inv["program"]), argv.join(" "));
                }
                Some("native_subagent") => println!(
                    "      native driver of {}, passed with --agents",
                    short(&inv["launched_by"])
                ),
                Some("attached_session") => println!(
                    "      handed to the attached session, which pulls it with next_stop (needs --control-attach and /attach accept)"
                ),
                _ => println!(
                    "      a busfactory run of {} under the lead",
                    short(&s["driver"])
                ),
            }
            if let Some(gate) = s["gate"].as_str() {
                println!("      gate: {}", strip_ansi(gate));
            }
        }
        println!("\nedges:");
        for e in plan["connections"].as_array().into_iter().flatten() {
            let mut line = format!(
                "  {} {} -> {}",
                short(&e["kind"]),
                short(&e["from"]),
                short(&e["to"])
            );
            for (k, label) in [
                ("when", "when"),
                ("via", "via"),
                ("lineage", "lineage"),
                ("max_iterations", "at most"),
            ] {
                if !e[k].is_null() {
                    line.push_str(&format!("  {label} {}", short(&e[k])));
                }
            }
            println!("{line}");
        }
        if let Some(needed) = plan["attached_sessions"]["needed"].as_u64() {
            let now = match plan["attached_sessions"]["available"].as_u64() {
                None => {
                    "how many are attached now is not known here (pass --attached-now N)".to_owned()
                }
                Some(n) if n >= needed => format!("{n} attached now"),
                Some(n) => format!("{n} attached now, {} short", needed - n),
            };
            let s = if needed == 1 { "" } else { "s" };
            let widest = plan["attached_sessions"]["widest"]
                .as_u64()
                .unwrap_or(needed);
            let wide = if widest > needed {
                let lanes = plan["envelope"]["max_parallel"].as_u64().unwrap_or(1);
                format!(" ({widest} wide, but max_parallel {lanes} runs {needed} at a time)")
            } else {
                String::new()
            };
            println!("\nattached sessions: needs {needed} attached session{s} at its widest point{wide}, {now}");
        }
        let env = &plan["envelope"];
        println!(
            "\nenvelope: up to {} driver runs; max_driver_shifts {}, max_parallel {}, max_wall_seconds {}",
            env["worst_case_driver_shifts"],
            short(&env["max_driver_shifts"]),
            short(&env["max_parallel"]),
            short(&env["max_wall_seconds"])
        );
        if let Some(held) = plan["approvals"]["stops"]
            .as_object()
            .filter(|m| !m.is_empty())
        {
            println!("approvals:");
            for (stop, kinds) in held {
                let kinds: Vec<String> =
                    kinds.as_array().into_iter().flatten().map(short).collect();
                println!("  {}: {}", strip_ansi(stop), kinds.join(", "));
            }
        }
        for note in plan["notes"].as_array().into_iter().flatten() {
            println!("note: {}", short(note));
        }
        // What each `on_fail` runs again (D-427): the chain's stop before it and itself. Only
        // printed, so no plan hash moves.
        for e in plan["connections"].as_array().into_iter().flatten() {
            if e["kind"] != "retry" {
                continue;
            }
            let mut again = vec![&e["to"], &e["from"]];
            again.dedup();
            let again: Vec<String> = again
                .into_iter()
                .map(|stop| {
                    let side_effects = plan["jev"]["decisions"]
                        .as_array()
                        .into_iter()
                        .flatten()
                        .any(|d| {
                            d["stop"] == *stop && d["request"]["risk_class"] == "side_effects"
                        });
                    let mark = if side_effects { " (side effects)" } else { "" };
                    format!("{}{mark}", short(stop))
                })
                .collect();
            println!(
                "retry: if {} fails, {} run again, up to {} times",
                short(&e["from"]),
                again.join(", "),
                e["max_iterations"]
            );
        }
        // What the scheduler would do (#288): who Jev picks and why, what a person is asked, what
        // each stop hands on, and which stops can run together. Nothing runs.
        let d = match route::sched::dry_run(plan) {
            Ok(d) => d,
            Err(why) => {
                for w in why {
                    println!("timetable: refused: {}", strip_ansi(&w));
                }
                return;
            }
        };
        println!("\ntimetable (policy {}):", short(&d["policy_revision"]));
        for s in d["stops"].as_array().into_iter().flatten() {
            let list = |v: &Value| -> String {
                let items: Vec<String> = v.as_array().into_iter().flatten().map(short).collect();
                if items.is_empty() {
                    "none".into()
                } else {
                    items.join(", ")
                }
            };
            let dec = &s["decision"];
            println!(
                "  {}: {} ({}), candidates {}",
                short(&s["key"]),
                dec["selected_runtime"]
                    .as_str()
                    .map_or("nobody".to_owned(), |r| strip_ansi(r).into_owned()),
                short(&dec["reason_code"]),
                list(&s["candidates"]),
            );
            let connections: Vec<String> = s["connection_candidates"]
                .as_array()
                .into_iter()
                .flatten()
                .map(|r| format!("{} when {}", short(&r["to"]), short(&r["when"])))
                .collect();
            println!(
                "      connections: {}",
                if connections.is_empty() {
                    "none".into()
                } else {
                    connections.join("; ")
                }
            );
            println!(
                "      asks: {}; driver handoffs: {}",
                list(&s["approvals"]),
                list(&s["driver_handoffs"])
            );
            let a = &s["artifact"];
            println!(
                "      artifact: {}, read by {}, validity tested by connections to {}",
                short(&a["output"]),
                list(&a["read_by"]),
                list(&a["validity_tested_by_connections_to"])
            );
        }
        let waves: Vec<String> = d["waves"]
            .as_array()
            .into_iter()
            .flatten()
            .map(|w| {
                format!(
                    "[{}]",
                    w.as_array()
                        .into_iter()
                        .flatten()
                        .map(short)
                        .collect::<Vec<_>>()
                        .join(", ")
                )
            })
            .collect();
        println!(
            "waves (max_parallel {}): {}",
            d["envelope"]["max_parallel"],
            waves.join(" ")
        );
    }

    if !dry_run {
        return Err(BusfactoryError::Usage(
            "route plan only runs as --dry-run: running a plan is the scheduler's job (#288)"
                .into(),
        ));
    }
    let drivers = drivers(g)?;
    let (path, wf, mut plan) = match plan_of(g, target, &drivers, redactor)? {
        Ok(p) => p,
        Err(code) => return Ok(code),
    };
    if let Some(lock) = locked {
        let saved = saved_plan(lock)?;
        let changes = diff(&saved, &plan);
        if !changes.is_empty() {
            print_changes(g, &saved, &plan, &changes);
            eprintln!(
                "busfactory: the plan of {} differs from {}",
                path.display(),
                lock.display()
            );
            // Drift from the locked plan.
            return Ok(13);
        }
    }
    if plan["attached_sessions"].is_object() {
        // --attached-now wins; otherwise a live session says how many are attached to it.
        if let Some(n) = attached_now.or_else(|| attached_in_live_session(session)) {
            plan["attached_sessions"]["available"] = n.into();
        }
    }
    if g.json {
        println!(
            "{}",
            serde_json::to_string_pretty(&plan).unwrap_or_default()
        );
    } else {
        print_plan(
            &path,
            &plan,
            busfactory_core::route::host::unhosted(&wf).as_deref(),
        );
    }
    Ok(0)
}

/// How many sessions are attached to the live session (`--session`, or the only one), asked over its
/// control socket (a status read never takes the controller slot). None when none answers.
fn attached_in_live_session(session: Option<&str>) -> Option<usize> {
    #[cfg(unix)]
    let asked = {
        use busfactory_mcp::SessionLink;
        let link = busfactory_control::Link::new(
            busfactory_control::default_runtime_dir(),
            session.map(str::to_owned),
        );
        link.call_quick("route-plan", serde_json::json!({"op": "status"}))
            .ok()
    };
    #[cfg(not(unix))]
    let asked: Option<Value> = {
        let _ = session;
        None
    };
    asked?["attached_capacity"].as_u64().map(|n| n as usize)
}

/// A plan saved with `plan --dry-run --json`. One whose stored hash does not match its content
/// was edited by hand, which is said, and it is still compared as it is.
fn saved_plan(path: &Path) -> Result<Value, BusfactoryError> {
    let text = read(path)?;
    let plan: Value = serde_json::from_str(&text).map_err(|e| {
        BusfactoryError::Usage(format!("{}: not a saved plan: {e}", path.display()))
    })?;
    let named_plan = plan["kind"]
        .as_str()
        .is_some_and(|k| k.starts_with("busfactory.") && k.ends_with(".plan"));
    if named_plan {
        if let Some(said) = plan_refusal(&plan, path) {
            return Err(BusfactoryError::Usage(said));
        }
    }
    if plan["kind"] != "busfactory.route.plan" {
        return Err(BusfactoryError::Usage(format!(
            "{}: not a saved plan (busfactory route plan --dry-run --json)",
            path.display()
        )));
    }
    if plan["plan_hash"].as_str() != Some(plan_hash(&plan).as_str()) {
        eprintln!("busfactory: warning: {} was edited after it was planned: its plan_hash does not match its content", path.display());
    }
    Ok(plan)
}

/// A value on one line, for a person. Route text can hold escape sequences (#277), so they
/// are taken out.
fn short(v: &Value) -> String {
    let s = match v {
        Value::Null => "(none)".to_owned(),
        Value::String(s) => strip_ansi(s).into_owned(),
        other => other.to_string(),
    };
    if s.chars().count() > 120 {
        format!("{}...", s.chars().take(117).collect::<String>())
    } else {
        s
    }
}

fn print_changes(g: &Global, a: &Value, b: &Value, changes: &[Change]) {
    if g.json {
        println!(
            "{}",
            json!({"same": changes.is_empty(), "a": a["plan_hash"], "b": b["plan_hash"], "changes": changes})
        );
    } else if changes.is_empty() {
        println!("same plan ({})", short(&a["plan_hash"]));
    } else {
        for c in changes {
            println!(
                "{}: {} -> {}",
                strip_ansi(&c.path),
                short(&c.a),
                short(&c.b)
            );
        }
    }
}

/// `route diff <a> <b>`: each side a route (name or `.toml`) or a saved plan (`.json`).
pub fn diff_cmd(g: &Global, a: &str, b: &str, redactor: &Redactor) -> Result<u8, BusfactoryError> {
    let drivers = drivers(g)?;
    let mut sides = Vec::new();
    for target in [a, b] {
        if target.ends_with(".json") {
            sides.push(saved_plan(&resolve(g, target)?.0)?);
        } else {
            match plan_of(g, target, &drivers, redactor)? {
                Ok((_, _, plan)) => sides.push(plan),
                Err(code) => return Ok(code),
            }
        }
    }
    print_changes(g, &sides[0], &sides[1], &diff(&sides[0], &sides[1]));
    Ok(0)
}

/// One line of git's output in the project, with the repository's own hooks and filesystem
/// monitor turned off (a repository is someone else's input). `Err` is why not.
fn git(dir: &Path, args: &[&str]) -> Result<String, String> {
    let out = std::process::Command::new("git")
        .arg("-C")
        .arg(dir)
        .args([
            "-c",
            "core.fsmonitor=false",
            "-c",
            "core.hooksPath=/dev/null",
        ])
        .args(args)
        .env("GIT_OPTIONAL_LOCKS", "0")
        .stdin(std::process::Stdio::null())
        .output()
        .map_err(|e| format!("git did not run: {e}"))?;
    if out.status.success() {
        Ok(String::from_utf8_lossy(&out.stdout).trim().to_owned())
    } else {
        Err("not a git repository, or one with no commit yet".into())
    }
}

/// `route manifest <target> [--input <text>|-] [--rerun-of <run>]`.
pub fn manifest(
    g: &Global,
    target: &str,
    input: Option<&str>,
    rerun_of: Option<String>,
    redactor: &Redactor,
) -> Result<u8, BusfactoryError> {
    let input = match input {
        Some("-") => {
            let mut text = String::new();
            std::io::stdin()
                .take(MAX_FILE_BYTES + 1)
                .read_to_string(&mut text)
                .map_err(|e| BusfactoryError::Usage(format!("stdin: {e}")))?;
            Some(text)
        }
        other => other.map(str::to_owned),
    };
    let drivers = drivers(g)?;
    let (_, _, plan) = match plan_of(g, target, &drivers, redactor)? {
        Ok(p) => p,
        Err(code) => return Ok(code),
    };
    let dir = g.project_dir()?;
    let limits = busfactory_core::config::Limits::default();
    let facts = JourneyFacts {
        rerun_of,
        input,
        busfactory_version: env!("CARGO_PKG_VERSION").to_owned(),
        os: std::env::consts::OS.to_owned(),
        arch: std::env::consts::ARCH.to_owned(),
        base_commit: git(&dir, &["rev-parse", "--verify", "HEAD"]),
        dirty: git(&dir, &["status", "--porcelain", "--untracked-files=no"]).map(|s| !s.is_empty()),
        env_names: std::env::vars_os()
            .map(|(k, _)| k.to_string_lossy().into_owned())
            .collect(),
        budgets: json!({
            "max_turns": limits.max_turns,
            "max_tokens_total": limits.max_tokens_total,
            "max_cost_usd": limits.max_cost_usd,
            "max_concurrent_shifts": limits.max_concurrent_shifts,
        }),
    };
    let mut m = journey_manifest(&plan, &facts);
    redactor.redact_json(&mut m);
    println!("{}", serde_json::to_string_pretty(&m).unwrap_or_default());
    Ok(0)
}

/// `route export <target> [--dir <dir>] [--apply <hash>]`.
pub fn export(
    g: &Global,
    target: &str,
    dir: Option<&Path>,
    apply: Option<&str>,
    redactor: &Redactor,
) -> Result<u8, BusfactoryError> {
    let drivers = drivers(g)?;
    let (_, wf, _) = match plan_of(g, target, &drivers, redactor)? {
        Ok(p) => p,
        Err(code) => return Ok(code),
    };
    let project = g.project_dir()?;
    let dir = dir.map_or_else(|| project.join(".claude/agents"), |d| project.join(d));
    let preview = native::preview(&wf, &drivers, &dir).map_err(BusfactoryError::Usage)?;
    if let Some(consent) = apply {
        let written = native::apply(&preview, consent).map_err(BusfactoryError::Usage)?;
        if g.json {
            println!("{}", json!({ "written": written }));
        } else {
            for p in &written {
                println!("wrote {}", p.display());
            }
            if written.is_empty() {
                println!("nothing to write");
            }
        }
        return Ok(0);
    }
    if g.json {
        let files: Vec<&str> = preview.files.iter().map(|f| f.name.as_str()).collect();
        println!(
            "{}",
            json!({ "dir": preview.dir, "files": files, "diff": preview.diff, "hash": preview.hash })
        );
    } else if preview.files.is_empty() {
        println!(
            "{} already matches; nothing to write",
            preview.dir.display()
        );
    } else {
        print!("{}", strip_ansi(&preview.diff));
        println!(
            "\nnothing was written. To write these files into {}:",
            preview.dir.display()
        );
        println!(
            "  busfactory route export {target} --apply {}",
            preview.hash
        );
    }
    Ok(0)
}
