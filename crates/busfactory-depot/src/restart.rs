use busfactory_core::process::Run;
use busfactory_depot_core::{DepotError, ErrorCode};

use crate::audit::Posted;
use crate::client::HttpClient;

pub const CONTAINER: &str = "depot-coordinator";

#[derive(Clone, Debug, Default, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct ConfigChanges {
    pub changed: Vec<String>,
    pub restart_needed: Vec<String>,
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

pub async fn reload(client: &HttpClient) -> Result<ConfigChanges, DepotError> {
    client.reload().await.map_err(|e| {
        if e.code == ErrorCode::CoordinatorUnavailable {
            DepotError::new(
                e.code,
                format!(
                    "{} (on the manager, docker kill --signal=HUP {CONTAINER} does the same by signal)",
                    e.message
                ),
            )
        } else {
            e
        }
    })
}

pub async fn restart(client: &HttpClient, reason: &str) -> Result<serde_json::Value, DepotError> {
    let here = std::process::Command::new("docker")
        .args(["inspect", "--format", "{{.State.Running}}", CONTAINER])
        .run_output();
    match here {
        Ok(out) if out.status.success() => {}
        Ok(_) => {
            return Err(DepotError::new(
                ErrorCode::InvalidState,
                format!("restart runs on the manager, and docker here has no container {CONTAINER}; nothing was recorded or restarted"),
            ))
        }
        Err(e) => {
            return Err(DepotError::new(
                ErrorCode::InvalidState,
                format!("restart runs on the manager, and docker cannot be run here ({e}); nothing was recorded or restarted"),
            ))
        }
    }
    let warning = record_intent(client, reason).await;
    match std::process::Command::new("docker")
        .args(["restart", CONTAINER])
        .run_output()
    {
        Ok(out) if out.status.success() => {
            Ok(serde_json::json!({ "restarted": CONTAINER, "reason": reason, "warning": warning }))
        }
        Ok(out) => Err(DepotError::new(
            ErrorCode::Internal,
            format!(
                "docker restart {CONTAINER} exited with {}: {}",
                out.status,
                String::from_utf8_lossy(&out.stderr).trim()
            ),
        )),
        Err(e) => Err(DepotError::new(
            ErrorCode::Internal,
            format!("cannot run docker: {e}"),
        )),
    }
}
