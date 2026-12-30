#[cfg(feature = "driver-swarm")]
use std::time::Duration;

use async_trait::async_trait;
#[cfg(feature = "driver-swarm")]
use bollard::container::LogOutput;
#[cfg(feature = "driver-swarm")]
use bollard::models::{ContainerCreateBody, DeviceRequest, HostConfig};
#[cfg(feature = "driver-swarm")]
use bollard::query_parameters::{LogsOptionsBuilder, RemoveContainerOptionsBuilder};
#[cfg(feature = "driver-swarm")]
use bollard::Docker;
#[cfg(feature = "driver-swarm")]
use futures_util::StreamExt;

#[cfg(feature = "driver-swarm")]
const QUERY_TIMEOUT: Duration = Duration::from_secs(120);

#[async_trait]
pub trait CardQuery: Send + Sync {
    async fn list(&self) -> Result<String, String>;
}

#[cfg(feature = "driver-swarm")]
pub struct DockerCards {
    pub image: String,
}

pub fn is_timeout(error: &str) -> bool {
    error.contains("no answer in") || error.contains("Timeout error")
}

#[cfg(feature = "driver-swarm")]
fn first_line(said: &str) -> &str {
    said.lines()
        .map(str::trim)
        .find(|l| !l.is_empty())
        .unwrap_or("no output")
}

#[cfg(feature = "driver-swarm")]
pub async fn run_container(
    docker: &Docker,
    body: ContainerCreateBody,
    what: &str,
    limit: Duration,
) -> Result<String, String> {
    let made = docker
        .create_container(None, body)
        .await
        .map_err(|e| format!("{what} failed: {}", first_line(&e.to_string())))?;
    let outcome = tokio::time::timeout(limit, finish(docker, &made.id, what))
        .await
        .unwrap_or_else(|_| Err(format!("{what} failed: no answer in {}s", limit.as_secs())));
    let gone = RemoveContainerOptionsBuilder::new().force(true).build();
    let _ = docker.remove_container(&made.id, Some(gone)).await;
    outcome
}

#[cfg(feature = "driver-swarm")]
async fn finish(docker: &Docker, id: &str, what: &str) -> Result<String, String> {
    docker
        .start_container(id, None)
        .await
        .map_err(|e| format!("{what} failed: {}", first_line(&e.to_string())))?;
    let code = match docker.wait_container(id, None).next().await {
        Some(Ok(done)) => done.status_code,
        Some(Err(bollard::errors::Error::DockerContainerWaitError { code, .. })) => code,
        Some(Err(e)) => return Err(format!("{what} failed: {}", first_line(&e.to_string()))),
        None => {
            return Err(format!(
                "{what} failed: the container's wait ended without an answer"
            ))
        }
    };
    let mut stdout = String::new();
    let mut stderr = String::new();
    let options = LogsOptionsBuilder::new().stdout(true).stderr(true).build();
    let mut logs = docker.logs(id, Some(options));
    while let Some(Ok(chunk)) = logs.next().await {
        match chunk {
            LogOutput::StdErr { message } => stderr.push_str(&String::from_utf8_lossy(&message)),
            other => stdout.push_str(&String::from_utf8_lossy(&other.into_bytes())),
        }
    }
    if code == 0 {
        return Ok(stdout);
    }
    let said = if stderr.trim().is_empty() {
        &stdout
    } else {
        &stderr
    };
    Err(format!("{what} failed: {}", first_line(said)))
}

#[cfg(feature = "driver-swarm")]
impl DockerCards {
    async fn run(&self, docker: &Docker) -> Result<String, String> {
        let body = ContainerCreateBody {
            image: Some(self.image.clone()),
            cmd: Some(vec!["nvidia-smi".to_owned(), "-L".to_owned()]),
            host_config: Some(HostConfig {
                device_requests: Some(vec![DeviceRequest {
                    count: Some(-1),
                    capabilities: Some(vec![vec!["gpu".to_owned()]]),
                    ..Default::default()
                }]),
                ..Default::default()
            }),
            ..Default::default()
        };
        run_container(docker, body, "the card query", QUERY_TIMEOUT).await
    }
}

#[cfg(feature = "driver-swarm")]
#[async_trait]
impl CardQuery for DockerCards {
    async fn list(&self) -> Result<String, String> {
        let docker =
            Docker::connect_with_defaults().map_err(|e| format!("cannot reach docker: {e}"))?;
        self.run(&docker).await
    }
}
