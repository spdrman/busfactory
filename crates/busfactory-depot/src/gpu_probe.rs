use std::time::Duration;

use async_trait::async_trait;
use bollard::container::LogOutput;
use bollard::models::{ContainerCreateBody, DeviceRequest, HostConfig};
use bollard::query_parameters::{LogsOptionsBuilder, RemoveContainerOptionsBuilder};
use bollard::Docker;
use futures_util::StreamExt;

const QUERY_TIMEOUT: Duration = Duration::from_secs(120);

#[async_trait]
pub trait CardQuery: Send + Sync {
    async fn list(&self) -> Result<String, String>;
}

pub struct DockerCards {
    pub image: String,
}

pub fn is_timeout(error: &str) -> bool {
    error.contains("no answer in") || error.contains("Timeout error")
}

fn first_line(said: &str) -> &str {
    said.lines()
        .map(str::trim)
        .find(|l| !l.is_empty())
        .unwrap_or("no output")
}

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
        let made = docker
            .create_container(None, body)
            .await
            .map_err(|e| format!("the card query failed: {}", first_line(&e.to_string())))?;
        let outcome = tokio::time::timeout(QUERY_TIMEOUT, self.finish(docker, &made.id))
            .await
            .unwrap_or_else(|_| {
                Err(format!(
                    "the card query failed: no answer in {}s",
                    QUERY_TIMEOUT.as_secs()
                ))
            });
        let gone = RemoveContainerOptionsBuilder::new().force(true).build();
        let _ = docker.remove_container(&made.id, Some(gone)).await;
        outcome
    }

    async fn finish(&self, docker: &Docker, id: &str) -> Result<String, String> {
        docker
            .start_container(id, None)
            .await
            .map_err(|e| format!("the card query failed: {}", first_line(&e.to_string())))?;
        let code = match docker.wait_container(id, None).next().await {
            Some(Ok(done)) => done.status_code,
            Some(Err(bollard::errors::Error::DockerContainerWaitError { code, .. })) => code,
            Some(Err(e)) => {
                return Err(format!(
                    "the card query failed: {}",
                    first_line(&e.to_string())
                ))
            }
            None => {
                return Err(
                    "the card query failed: the container's wait ended without an answer"
                        .to_owned(),
                )
            }
        };
        let mut stdout = String::new();
        let mut stderr = String::new();
        let options = LogsOptionsBuilder::new().stdout(true).stderr(true).build();
        let mut logs = docker.logs(id, Some(options));
        while let Some(Ok(chunk)) = logs.next().await {
            match chunk {
                LogOutput::StdErr { message } => {
                    stderr.push_str(&String::from_utf8_lossy(&message))
                }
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
        Err(format!("the card query failed: {}", first_line(said)))
    }
}

#[async_trait]
impl CardQuery for DockerCards {
    async fn list(&self) -> Result<String, String> {
        let docker =
            Docker::connect_with_defaults().map_err(|e| format!("cannot reach docker: {e}"))?;
        self.run(&docker).await
    }
}
