use std::path::{Path, PathBuf};

use busfactory_depot_core::config::{discover, DepotConfig};
use busfactory_depot_core::outcome::exit;
use busfactory_depot_core::{DepotError, ErrorCode};
use serde_json::{json, Value};

use crate::backup::{self, Failover, Step};
use crate::cli::Action;

fn load(config: Option<&Path>) -> Result<DepotConfig, u8> {
    DepotConfig::load(discover(config).as_deref()).map_err(|e| {
        eprintln!("depot: {} [{}]", e.message, e.code.as_str());
        exit::VALIDATION
    })
}

fn failed(e: impl std::fmt::Display) -> u8 {
    eprintln!("depot: {e}");
    exit::INFRASTRUCTURE
}

pub fn drill_report(backup: &Path, scratch: Option<&Path>) -> Result<Value, DepotError> {
    let held;
    let scratch = match scratch {
        Some(dir) => dir,
        None => {
            held = tempfile::tempdir()
                .map_err(|e| DepotError::new(ErrorCode::Internal, e.to_string()))?;
            held.path()
        }
    };
    let report = backup::drill(backup, scratch)?;
    Ok(json!({"passengers": report.passenger_count, "files": report.files_checked}))
}

pub fn restore_report(backup: &Path, state_dir: &Path) -> Result<Value, DepotError> {
    let report = backup::restore(backup, state_dir)?;
    Ok(json!({"passengers": report.passenger_count, "files": report.files_checked}))
}

pub fn status_report(config: &DepotConfig) -> Result<Value, DepotError> {
    let settings = config
        .server
        .backup
        .as_ref()
        .ok_or_else(|| DepotError::new(ErrorCode::InvalidConfig, "server.backup is not set"))?;
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| d.as_millis() as u64);
    let status = backup::status(&settings.to);
    let late = backup::health(settings, now);
    Ok(json!({
        "last_backup_ms": status.last_backup_ms,
        "last_drill_ms": status.last_drill_ms,
        "last_drill_ok": status.last_drill_ok,
        "last_passing_drill_ms": status.last_passing_drill_ms,
        "late": late,
    }))
}

pub fn newest_backup(config: &DepotConfig) -> Result<PathBuf, DepotError> {
    let settings = config
        .server
        .backup
        .as_ref()
        .ok_or_else(|| DepotError::new(ErrorCode::InvalidConfig, "server.backup is not set"))?;
    backup::latest(&settings.to).ok_or_else(|| {
        DepotError::new(
            ErrorCode::InvalidState,
            format!("no backup in {}", settings.to.display()),
        )
    })
}

pub fn failover_steps(
    config: &DepotConfig,
    plan: &Failover,
    chosen: Option<&Path>,
) -> Result<Vec<Step>, DepotError> {
    if let Some(chosen) = chosen {
        return Ok(backup::failover_plan(plan, chosen));
    }
    let settings = config
        .server
        .backup
        .as_ref()
        .ok_or_else(|| DepotError::new(ErrorCode::InvalidConfig, "server.backup is not set"))?;
    let latest = backup::latest(&settings.to).ok_or_else(|| {
        DepotError::new(
            ErrorCode::InvalidState,
            format!("no backup in {}", settings.to.display()),
        )
    })?;
    Ok(backup::failover_plan(plan, &latest))
}

pub fn steps_json(steps: &[Step]) -> Value {
    let listed: Vec<Value> = steps
        .iter()
        .map(|step| match &step.write {
            Some((file, text)) => json!({"what": step.what, "write": {"file": file, "text": text}}),
            None => json!({"what": step.what, "command": step.argv}),
        })
        .collect();
    json!({"dry_run": true, "steps": listed})
}

pub fn failover_done(steps: &[Step]) -> Result<Value, DepotError> {
    let done = backup::run_steps(steps, &backup::command)
        .map_err(|e| DepotError::new(ErrorCode::Internal, e))?;
    Ok(json!({"dry_run": false, "done": done}))
}

pub fn run(action: Action, config: Option<&Path>, json: bool) -> u8 {
    match action {
        Action::BackupDrill { backup, scratch } => {
            match drill_report(&backup, scratch.as_deref()) {
                Ok(report) if json => {
                    println!("{report}");
                    0
                }
                Ok(report) => {
                    println!(
                        "restored in a scratch directory: {} passengers, {} files checked",
                        report["passengers"], report["files"]
                    );
                    0
                }
                Err(e) => failed(e.message),
            }
        }
        Action::BackupRestore { backup, state_dir } => match restore_report(&backup, &state_dir) {
            Ok(report) if json => {
                println!("{report}");
                0
            }
            Ok(report) => {
                println!(
                        "restored {} passengers ({} files); files that were there are kept as .superseded",
                        report["passengers"], report["files"]
                    );
                0
            }
            Err(e) => failed(e.message),
        },
        Action::BackupStatus => {
            let config = match load(config) {
                Ok(config) => config,
                Err(code) => return code,
            };
            let report = match status_report(&config) {
                Ok(report) => report,
                Err(e) => {
                    eprintln!("depot: {}", e.message);
                    return exit::VALIDATION;
                }
            };
            let late: Vec<&str> = report["late"]
                .as_array()
                .map(|l| l.iter().filter_map(Value::as_str).collect())
                .unwrap_or_default();
            if json {
                println!("{report}");
            } else {
                let at = |key: &str| {
                    report[key]
                        .as_u64()
                        .map_or("never".to_string(), |ms| format!("{ms} ms since the epoch"))
                };
                println!("last backup: {}", at("last_backup_ms"));
                println!("last passing drill: {}", at("last_passing_drill_ms"));
                for line in &late {
                    println!("late: {line}");
                }
            }
            if late.is_empty() {
                0
            } else {
                exit::INFRASTRUCTURE
            }
        }
        Action::Failover {
            target_host,
            old_host,
            unit,
            state_dir,
            restore_dir,
            new_url,
            pointer_file,
            dry_run,
        } => {
            let config = match load(config) {
                Ok(config) => config,
                Err(code) => return code,
            };
            let plan = Failover {
                target_host,
                old_host,
                unit,
                state_dir,
                restore_dir,
                new_url,
                pointer_file,
            };
            let steps = match failover_steps(&config, &plan, None) {
                Ok(steps) => steps,
                Err(e) if e.code == ErrorCode::InvalidConfig => {
                    eprintln!("depot: {}", e.message);
                    return exit::VALIDATION;
                }
                Err(e) => return failed(e.message),
            };
            if dry_run && json {
                println!("{}", steps_json(&steps));
                return 0;
            }
            if dry_run {
                for step in &steps {
                    match &step.write {
                        Some((file, text)) => {
                            println!("{}: write {:?} to {file}", step.what, text.trim_end())
                        }
                        None => println!("{}: {}", step.what, step.argv.join(" ")),
                    }
                }
                return 0;
            }
            match failover_done(&steps) {
                Ok(done) if json => {
                    println!("{done}");
                    0
                }
                Ok(done) => {
                    done["done"]
                        .as_array()
                        .into_iter()
                        .flatten()
                        .for_each(|line| println!("{}", line.as_str().unwrap_or_default()));
                    0
                }
                Err(e) => failed(e.message),
            }
        }
        _ => exit::NOT_BUILT,
    }
}
