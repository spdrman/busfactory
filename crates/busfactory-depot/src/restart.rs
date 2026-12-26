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

pub async fn restart(client: &HttpClient, reason: &str) -> Result<u8, DepotError> {
    if let Some(warning) = record_intent(client, reason).await {
        eprintln!("depot: warning: {warning}");
    }
    match std::process::Command::new("docker")
        .args(["restart", CONTAINER])
        .run_spawn(
            std::process::Stdio::null(),
            std::process::Stdio::inherit(),
            std::process::Stdio::inherit(),
        )
        .and_then(|mut child| child.wait())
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
