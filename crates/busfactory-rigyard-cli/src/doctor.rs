use std::os::unix::fs::PermissionsExt;
use std::path::PathBuf;
use std::process::Command;

use serde::Serialize;

use crate::drive::launcher_path;
use crate::route::{offrig_shims, routed_programs, status};
use crate::state::State;

#[derive(Debug, Serialize)]
pub struct Check {
    pub name: &'static str,
    pub level: &'static str,
    pub detail: String,
}

fn check(name: &'static str, level: &'static str, detail: impl Into<String>) -> Check {
    Check {
        name,
        level,
        detail: detail.into(),
    }
}

fn foreign_found(path: &std::path::Path, said: &str) -> Check {
    check(
        "command_word",
        "fail",
        format!(
            "another `rigyard` is on PATH before this one: {} says {said:?}. Put this binary first or remove the other",
            path.display()
        ),
    )
}

pub fn run() -> Vec<Check> {
    let mut checks = Vec::new();
    match State::open() {
        Ok(state) => {
            let mut problems = state
                .journal
                .check()
                .unwrap_or_else(|e| vec![e.to_string()]);
            problems.extend(state.ledger.check().unwrap_or_else(|e| vec![e.to_string()]));
            if problems.is_empty() {
                checks.push(check(
                    "state",
                    "ok",
                    format!("{} opens and checks clean", state.dir.display()),
                ));
            } else {
                checks.push(check("state", "fail", problems.join("; ")));
            }
            let hosts = state
                .ledger
                .hosts(crate::state::tick())
                .map_or(0, |h| h.len());
            checks.push(if hosts == 0 {
                check(
                    "hosts",
                    "warn",
                    if cfg!(feature = "client-only") {
                        "no host is recorded; this build does not probe this machine"
                    } else {
                        "no host has been probed yet; run rigyard hosts probe"
                    },
                )
            } else {
                check("hosts", "ok", format!("{hosts} host(s) probed"))
            });
        }
        Err(e) => checks.push(check("state", "fail", e.message)),
    }
    checks.push(match launcher_path() {
        _ if cfg!(feature = "client-only") => check(
            "launcher",
            "ok",
            "not needed: this is a client-only build and runs no job here",
        ),
        Ok(path) => check("launcher", "ok", path.display().to_string()),
        Err(e) => check("launcher", "fail", e.message),
    });
    checks.push((|| -> Check {
    let ours = std::env::current_exe()
        .ok()
        .and_then(|p| std::fs::canonicalize(p).ok());
    let path = std::env::var_os("PATH").unwrap_or_default();
    let mut foreign: Option<(PathBuf, String)> = None;
    for dir in std::env::split_paths(&path) {
        let candidate = dir.join("rigyard");
        let runnable = candidate
            .metadata()
            .is_ok_and(|m| m.is_file() && m.permissions().mode() & 0o111 != 0);
        if !runnable {
            continue;
        }
        if std::fs::canonicalize(&candidate).ok() == ours {
            return match foreign {
                None => check(
                    "command_word",
                    "ok",
                    format!("rigyard on PATH is {}", candidate.display()),
                ),
                Some((other, said)) => foreign_found(&other, &said),
            };
        }
        if foreign.is_none() {
            let said = Command::new(&candidate)
                .arg("--version")
                .stdin(std::process::Stdio::null())
                .output()
                .map(|o| String::from_utf8_lossy(&o.stdout).trim().to_owned())
                .unwrap_or_else(|e| format!("it did not run: {e}"));
            if !(said.starts_with("rigyard ") && said.ends_with("(busfactory)")) {
                foreign = Some((candidate, said));
            }
        }
    }
    match foreign {
        Some((other, said)) => foreign_found(&other, &said),
        None => check(
            "command_word",
            "warn",
            "rigyard is not on PATH; nothing else answers to that name, so putting this binary on PATH is safe",
        ),
    }
})());
    let competing = offrig_shims(&routed_programs());
    checks.push(if competing.is_empty() {
        check(
            "competing_wrappers",
            "ok",
            "no offrig shim sits on a command rigyard routes",
        )
    } else {
        check(
            "competing_wrappers",
            "fail",
            competing
                .iter()
                .map(|(name, path)| {
                    format!("{name} resolves to an offrig shim at {}", path.display())
                })
                .collect::<Vec<_>>()
                .join("; "),
        )
    });
    checks.push(match status() {
        Ok(value) if value["installed"] == false => check("route", "ok", "not installed"),
        Ok(value) => {
            let changed: Vec<String> = ["files", "shims"]
                .iter()
                .flat_map(|key| value[key].as_array().into_iter().flatten())
                .filter(|item| item["state"] != "as installed")
                .map(|item| {
                    item["path"]
                        .as_str()
                        .or(item["name"].as_str())
                        .unwrap_or("?")
                        .to_owned()
                })
                .collect();
            if changed.is_empty() {
                check("route", "ok", "installed, every file as installed")
            } else {
                check(
                    "route",
                    "fail",
                    format!("changed since install: {}", changed.join(", ")),
                )
            }
        }
        Err(e) => check("route", "fail", e.message),
    });
    checks
}
