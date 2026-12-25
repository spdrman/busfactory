use std::path::Path;

use busfactory_depot_core::config::{discover, DepotConfig};
use busfactory_depot_core::outcome::exit;

use crate::backup::{self, Failover};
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

pub fn run(action: Action, config: Option<&Path>, json: bool) -> u8 {
    match action {
        Action::BackupDrill { backup, scratch } => {
            let scratch_dir;
            let scratch = match &scratch {
                Some(dir) => dir.as_path(),
                None => match tempfile::tempdir() {
                    Ok(dir) => {
                        scratch_dir = dir;
                        scratch_dir.path()
                    }
                    Err(e) => return failed(e),
                },
            };
            match backup::drill(&backup, scratch) {
                Ok(report) if json => {
                    println!(
                        "{}",
                        serde_json::json!({"passengers": report.passenger_count, "files": report.files_checked})
                    );
                    0
                }
                Ok(report) => {
                    println!(
                        "restored in a scratch directory: {} passengers, {} files checked",
                        report.passenger_count, report.files_checked
                    );
                    0
                }
                Err(e) => failed(e.message),
            }
        }
        Action::BackupRestore { backup, state_dir } => match backup::restore(&backup, &state_dir) {
            Ok(report) => {
                println!(
                    "restored {} passengers ({} files); files that were there are kept as .superseded",
                    report.passenger_count, report.files_checked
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
            let Some(settings) = config.server.backup else {
                eprintln!("depot: server.backup is not set");
                return exit::VALIDATION;
            };
            let now = std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map_or(0, |d| d.as_millis() as u64);
            let status = backup::status(&settings.to);
            let late = backup::health(&settings, now);
            if json {
                println!(
                    "{}",
                    serde_json::json!({
                        "last_backup_ms": status.last_backup_ms,
                        "last_drill_ms": status.last_drill_ms,
                        "last_drill_ok": status.last_drill_ok,
                        "last_passing_drill_ms": status.last_passing_drill_ms,
                        "late": late,
                    })
                );
            } else {
                let at = |ms: Option<u64>| {
                    ms.map_or("never".to_string(), |ms| format!("{ms} ms since the epoch"))
                };
                println!("last backup: {}", at(status.last_backup_ms));
                println!("last passing drill: {}", at(status.last_passing_drill_ms));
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
            let Some(settings) = config.server.backup else {
                eprintln!("depot: server.backup is not set");
                return exit::VALIDATION;
            };
            let Some(latest) = backup::latest(&settings.to) else {
                eprintln!("depot: no backup in {}", settings.to.display());
                return exit::INFRASTRUCTURE;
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
            let steps = backup::failover_plan(&plan, &latest);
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
            match backup::run_steps(&steps, &backup::command) {
                Ok(done) => {
                    done.iter().for_each(|line| println!("{line}"));
                    0
                }
                Err(e) => failed(e),
            }
        }
        _ => exit::NOT_BUILT,
    }
}
