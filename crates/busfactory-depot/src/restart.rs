use std::path::Path;

use busfactory_depot_core::config::DepotConfig;
use busfactory_depot_core::outcome::exit;
use busfactory_depot_core::{DepotError, ErrorCode};

use crate::audit::Posted;
use crate::client::HttpClient;

pub const CONTAINER: &str = "depot-coordinator";

#[derive(Clone, Debug, Default, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct ConfigChanges {
    pub changed: Vec<String>,
    pub restart_needed: Vec<String>,
}

pub fn config_command(path: Option<&Path>) -> Vec<String> {
    let mut command = ["exec", CONTAINER].map(str::to_owned).to_vec();
    match path {
        Some(p) => command.extend(["cat".to_owned(), p.display().to_string()]),
        None => command
            .extend(["sh", "-c", "cat \"${DEPOT_CONFIG:-/depot/config.toml}\""].map(str::to_owned)),
    }
    command
}

fn container_config(path: Option<&Path>) -> Result<DepotConfig, String> {
    let out = std::process::Command::new("docker")
        .args(config_command(path))
        .output()
        .map_err(|e| format!("cannot run docker: {e}"))?;
    if !out.status.success() {
        return Err(format!(
            "could not read the config in {CONTAINER}: {}",
            String::from_utf8_lossy(&out.stderr).trim()
        ));
    }
    DepotConfig::parse(&String::from_utf8_lossy(&out.stdout)).map_err(|e| e.message)
}

pub fn reload(config: Option<&Path>) -> u8 {
    if let Err(e) = container_config(config) {
        eprintln!("depot: {e}");
        return exit::VALIDATION;
    }
    match std::process::Command::new("docker")
        .args(["kill", "--signal=HUP", CONTAINER])
        .status()
    {
        Ok(status) if status.success() => {
            println!("asked {CONTAINER} to reload its config; the changed keys are in its log");
            0
        }
        Ok(status) => {
            eprintln!("depot: docker kill exited with {status}");
            exit::TRANSPORT
        }
        Err(e) => {
            eprintln!("depot: cannot run docker: {e}");
            exit::TRANSPORT
        }
    }
}

pub async fn record_intent(client: &HttpClient, reason: &str) -> Option<String> {
    let posted = Posted {
        kind: "restart_intent".into(),
        subject: "coordinator".into(),
        detail: serde_json::json!({ "reason": reason }),
    };
    client.post_audit(&posted).await.err().map(|e| {
        format!("the reason was not recorded ({}), so the next start will show as unexplained; restarting anyway", e.message)
    })
}

pub async fn restart(client: &HttpClient, reason: &str) -> Result<u8, DepotError> {
    if let Some(warning) = record_intent(client, reason).await {
        eprintln!("depot: warning: {warning}");
    }
    match std::process::Command::new("docker")
        .args(["restart", CONTAINER])
        .status()
    {
        Ok(status) if status.success() => Ok(0),
        Ok(status) => Err(DepotError::new(
            ErrorCode::Internal,
            format!("docker restart {CONTAINER} exited with {status}"),
        )),
        Err(e) => Err(DepotError::new(
            ErrorCode::Internal,
            format!("cannot run docker: {e}"),
        )),
    }
}
