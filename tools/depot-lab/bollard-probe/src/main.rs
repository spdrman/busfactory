//! Create one replicated passenger through bollard with everything depot needs on it, watch it, read its logs,
//! remove it. Talks plain HTTP to the lab manager's loopback API; the only argument is the passenger image.

use std::collections::HashMap;
use std::time::Duration;

use bollard::models::{
    Limit, ResourceObject, ServiceSpec, ServiceSpecMode, ServiceSpecModeReplicatedJob, TaskSpec,
    TaskSpecContainerSpec, TaskSpecPlacement, TaskSpecResources, TaskSpecRestartPolicy,
    TaskSpecRestartPolicyConditionEnum, TaskState,
};
use bollard::query_parameters::{ListTasksOptionsBuilder, LogsOptionsBuilder};
use bollard::{Docker, API_DEFAULT_VERSION};
use futures_util::StreamExt;

const NAME: &str = "depot-lab-bollard-a1";

#[tokio::main]
async fn main() -> Result<(), Box<dyn std::error::Error>> {
    let image = std::env::args()
        .nth(1)
        .ok_or("usage: bollard-probe <image@digest>")?;
    let docker = Docker::connect_with_http("tcp://127.0.0.1:2375", 240, API_DEFAULT_VERSION)?
        .negotiate_version()
        .await?;
    let version = docker.version().await?;
    println!(
        "engine {:?} api {:?}, client speaks {}",
        version.version,
        version.api_version,
        docker.client_version()
    );
    for bus in docker.list_nodes(None).await? {
        let description = bus.description.unwrap_or_default();
        println!(
            "bus {:?} resources {:?}",
            description.hostname, description.resources
        );
    }

    let nano_cpus = 500_000_000;
    let memory = 128 * 1024 * 1024;
    let spec = ServiceSpec {
        name: Some(NAME.into()),
        labels: Some(HashMap::from([
            ("depot.managed".into(), "true".into()),
            ("depot.fleet".into(), "lab".into()),
        ])),
        mode: Some(ServiceSpecMode {
            replicated_job: Some(ServiceSpecModeReplicatedJob {
                max_concurrent: Some(1),
                total_completions: Some(1),
            }),
            ..Default::default()
        }),
        task_template: Some(TaskSpec {
            container_spec: Some(TaskSpecContainerSpec {
                image: Some(image),
                command: Some(vec![
                    "sh".into(),
                    "-c".into(),
                    "echo via-bollard; sleep 3; exit 4".into(),
                ]),
                init: Some(true),
                ..Default::default()
            }),
            resources: Some(TaskSpecResources {
                limits: Some(Limit {
                    nano_cpus: Some(nano_cpus),
                    memory_bytes: Some(memory),
                    pids: Some(64),
                }),
                reservations: Some(ResourceObject {
                    nano_cpus: Some(nano_cpus),
                    memory_bytes: Some(memory),
                    ..Default::default()
                }),
                ..Default::default()
            }),
            restart_policy: Some(TaskSpecRestartPolicy {
                condition: Some(TaskSpecRestartPolicyConditionEnum::NONE),
                ..Default::default()
            }),
            placement: Some(TaskSpecPlacement {
                constraints: Some(vec!["node.labels.depot.enabled==true".into()]),
                ..Default::default()
            }),
            ..Default::default()
        }),
        ..Default::default()
    };
    println!(
        "created {:?}",
        docker.create_service(spec.clone(), None).await?
    );
    // the deterministic name is what reconciliation relies on: a second create has to be refused
    match docker.create_service(spec, None).await {
        Ok(second) => return Err(format!("duplicate name accepted: {second:?}").into()),
        Err(error) => println!("second create with the same name: {error}"),
    }

    let filters = HashMap::from([("service", vec![NAME])]);
    let mut finished = None;
    for _ in 0..240 {
        let options = ListTasksOptionsBuilder::new().filters(&filters).build();
        if let Some(status) = docker
            .list_tasks(Some(options))
            .await?
            .into_iter()
            .find_map(|t| t.status)
        {
            if matches!(
                status.state,
                Some(TaskState::COMPLETE | TaskState::FAILED | TaskState::REJECTED)
            ) {
                finished = Some(status);
                break;
            }
        }
        tokio::time::sleep(Duration::from_secs(1)).await;
    }
    let status = finished.ok_or("the task never finished")?;
    let exit = status.container_status.as_ref().and_then(|c| c.exit_code);
    println!(
        "state {:?} exit {exit:?} err {:?}",
        status.state, status.err
    );

    let options = LogsOptionsBuilder::new().stdout(true).stderr(true).build();
    let mut logs = docker.service_logs(NAME, Some(options));
    let mut text = String::new();
    while let Some(chunk) = logs.next().await {
        text.push_str(&chunk?.to_string());
    }
    println!("logs: {text:?}");

    docker.delete_service(NAME).await?;
    match docker.inspect_service(NAME, None).await {
        Ok(_) => return Err("the service is still there after delete".into()),
        Err(error) => println!("after delete: {error}"),
    }
    if exit != Some(4) || !text.contains("via-bollard") {
        return Err("exit code or logs did not come through".into());
    }
    Ok(())
}
