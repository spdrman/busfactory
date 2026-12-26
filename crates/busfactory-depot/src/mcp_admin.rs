use std::path::PathBuf;

use async_trait::async_trait;
use busfactory_depot_core::client::DepotClient;
use busfactory_depot_core::config::{discover, DepotConfig};
use busfactory_depot_core::{DepotError, ErrorCode};
use busfactory_mcp::DepotAdmin;
use serde_json::{json, Map, Value};

use crate::backup::Failover;
use crate::client::HttpClient;

pub struct Admin {
    pub config: Option<PathBuf>,
    pub coordinator: Option<String>,
}

fn text<'a>(args: &'a Map<String, Value>, key: &str) -> Option<&'a str> {
    args.get(key).and_then(Value::as_str)
}

fn path(args: &Map<String, Value>, key: &str) -> Option<PathBuf> {
    text(args, key).map(PathBuf::from)
}

fn volumes(args: &Map<String, Value>) -> Vec<String> {
    args.get("volumes")
        .and_then(Value::as_array)
        .map(|v| {
            v.iter()
                .filter_map(Value::as_str)
                .map(str::to_owned)
                .collect()
        })
        .unwrap_or_default()
}

fn required(args: &Map<String, Value>, key: &str) -> Result<String, DepotError> {
    text(args, key)
        .map(str::to_owned)
        .ok_or_else(|| DepotError::new(ErrorCode::InvalidArgument, format!("{key} is missing")))
}

async fn blocking<T: Send + 'static>(
    work: impl FnOnce() -> Result<T, DepotError> + Send + 'static,
) -> Result<T, DepotError> {
    tokio::task::spawn_blocking(work)
        .await
        .map_err(|e| DepotError::new(ErrorCode::Internal, e.to_string()))?
}

impl Admin {
    fn load(&self) -> Result<DepotConfig, DepotError> {
        DepotConfig::load(discover(self.config.as_deref()).as_deref()).and_then(
            |config| match &self.coordinator {
                Some(name) => config.select(name),
                None => Ok(config),
            },
        )
    }

    async fn client(&self) -> Result<HttpClient, DepotError> {
        HttpClient::connect_following(&self.load()?).await
    }
}

#[async_trait]
impl DepotAdmin for Admin {
    fn resolve(&self, tool: &str, args: &Map<String, Value>) -> Result<Map<String, Value>, String> {
        let mut resolved = args.clone();
        if tool == "depot_failover" {
            let config = self.load().map_err(|e| e.message)?;
            let newest = crate::backup_cli::newest_backup(&config).map_err(|e| e.message)?;
            resolved.insert("backup".into(), json!(newest.display().to_string()));
        }
        Ok(resolved)
    }

    fn plan(&self, tool: &str, args: &Map<String, Value>) -> Result<Vec<String>, String> {
        match tool {
            "depot_lab_host" => {
                crate::lab_hosts::plan(text(args, "inventory_toml").unwrap_or_default())
            }
            "depot_disk_probe" => Ok(crate::disk_probe::plan(
                &volumes(args),
                args.get("rounds").and_then(Value::as_u64).unwrap_or(300) as usize,
            )),
            _ => Ok(Vec::new()),
        }
    }

    async fn run(&self, tool: &str, args: &Map<String, Value>) -> Result<Value, DepotError> {
        match tool {
            "depot_reload" => Ok(json!(crate::restart::reload(&self.client().await?).await?)),
            "depot_restart" => {
                crate::restart::restart(&self.client().await?, &required(args, "reason")?).await
            }
            "depot_audit" => {
                let since = text(args, "since").unwrap_or("1h");
                Ok(json!(
                    crate::commands::audit_entries(&self.load()?, since).await?
                ))
            }
            "depot_report" => Ok(json!(
                crate::fleet_report::collect(&self.client().await?).await?
            )),
            "depot_tune" if args.get("seat_reservations") == Some(&json!(true)) => {
                let days = args.get("days").and_then(Value::as_u64).map_or(
                    busfactory_depot_core::seat_reservations::DEFAULT_DAYS,
                    |d| d as u32,
                );
                Ok(json!(self.client().await?.seat_reservations(days).await?))
            }
            "depot_tune" => {
                let config = self.load()?;
                let windows = blocking(move || crate::tuning::windows(&config)).await?;
                Ok(crate::tuning::windows_json(&windows))
            }
            "depot_state_move" => {
                let (config, to, blobs) =
                    (self.config.clone(), path(args, "to"), path(args, "blobs"));
                let to =
                    to.ok_or_else(|| DepotError::new(ErrorCode::InvalidArgument, "to is missing"))?;
                blocking(move || {
                    crate::state_move::move_to(config.as_deref(), &to, blobs.as_deref())
                })
                .await
            }
            "depot_backup_status" => crate::backup_cli::status_report(&self.load()?),
            "depot_backup_drill" => {
                let backup = path(args, "backup").unwrap_or_default();
                blocking(move || crate::backup_cli::drill_report(&backup, None)).await
            }
            "depot_backup_restore" => {
                let backup = path(args, "backup").unwrap_or_default();
                let state_dir = path(args, "state_dir").unwrap_or_default();
                blocking(move || crate::backup_cli::restore_report(&backup, &state_dir)).await
            }
            "depot_failover" => {
                let plan = Failover {
                    target_host: required(args, "target_host")?,
                    old_host: text(args, "old_host").map(str::to_owned),
                    unit: text(args, "unit").unwrap_or("depot-coordinator").to_owned(),
                    state_dir: required(args, "state_dir")?,
                    restore_dir: required(args, "restore_dir")?,
                    new_url: required(args, "new_url")?,
                    pointer_file: text(args, "pointer_file").map(str::to_owned),
                };
                let chosen = text(args, "backup").map(std::path::PathBuf::from);
                let steps =
                    crate::backup_cli::failover_steps(&self.load()?, &plan, chosen.as_deref())?;
                if args.get("dry_run") == Some(&json!(true)) {
                    return Ok(crate::backup_cli::steps_json(&steps));
                }
                blocking(move || crate::backup_cli::failover_done(&steps)).await
            }
            "depot_lab_host" => {
                let inventory = text(args, "inventory_toml").unwrap_or_default().to_owned();
                let ok = args.get("privileged_ok") == Some(&json!(true));
                blocking(move || {
                    crate::lab_hosts::pick_text(&inventory, ok)
                        .map(|(choice, _)| crate::lab_hosts::choice_json(&choice))
                        .map_err(|(_, lines)| {
                            DepotError::new(ErrorCode::Unschedulable, lines.join("; "))
                        })
                })
                .await
            }
            "depot_disk_probe" => {
                let config = self.load()?;
                let volumes = volumes(args);
                let rounds = args.get("rounds").and_then(Value::as_u64).unwrap_or(300) as usize;
                let iscsi = path(args, "iscsi_config");
                let probed = blocking(move || {
                    crate::disk_probe::probe(&config, volumes, None, rounds, None, iscsi, true)
                })
                .await?;
                if probed.any {
                    Ok(probed.body)
                } else {
                    Err(DepotError::new(
                        ErrorCode::BackendError,
                        probed.body.to_string(),
                    ))
                }
            }
            other => Err(DepotError::new(
                ErrorCode::InvalidArgument,
                format!("unknown tool {other}"),
            )),
        }
    }
}
