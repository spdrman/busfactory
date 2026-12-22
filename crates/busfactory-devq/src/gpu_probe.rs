use std::time::Duration;

use async_trait::async_trait;

const QUERY_TIMEOUT: Duration = Duration::from_secs(60);

#[async_trait]
pub trait CardQuery: Send + Sync {
    async fn list(&self) -> Result<String, String>;
}

pub struct DockerCards {
    pub image: String,
}

#[async_trait]
impl CardQuery for DockerCards {
    async fn list(&self) -> Result<String, String> {
        let mut command = tokio::process::Command::new("docker");
        command
            .args(["run", "--rm", "--pull", "never", "--gpus", "all"])
            .arg(&self.image)
            .args(["nvidia-smi", "-L"])
            .kill_on_drop(true);
        let done = tokio::time::timeout(QUERY_TIMEOUT, command.output())
            .await
            .map_err(|_| format!("no answer in {}s", QUERY_TIMEOUT.as_secs()))?
            .map_err(|e| format!("cannot run docker: {e}"))?;
        if done.status.success() {
            return Ok(String::from_utf8_lossy(&done.stdout).into_owned());
        }
        let said = String::from_utf8_lossy(&done.stderr);
        let first = said
            .lines()
            .find(|l| !l.trim().is_empty())
            .unwrap_or("no output");
        Err(format!("the card query failed: {}", first.trim()))
    }
}
