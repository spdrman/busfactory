#![allow(clippy::disallowed_methods)]
//! #416 on a real Swarm: `cargo build` and `cargo test` of uncommitted source on the other bus,
//! through the runner in the reference image. Only runs inside the depot lab (privileged dind), see
//! `tools/depot-lab/runner-416.sh`.
#![cfg(unix)]

#[path = "../../busfactory-depot-runner/tests/stub/mod.rs"]
mod stub;

use std::collections::{BTreeMap, HashMap};
use std::path::Path;
use std::process::Command;
use std::time::{Duration, Instant};

use bollard::models::{
    Limit, ResourceObject, SecretSpec, ServiceSpec, ServiceSpecMode, ServiceSpecModeReplicatedJob,
    TaskSpec, TaskSpecContainerSpec, TaskSpecContainerSpecFile, TaskSpecContainerSpecSecrets,
    TaskSpecPlacement, TaskSpecResources, TaskSpecRestartPolicy,
    TaskSpecRestartPolicyConditionEnum, TaskState, TaskStatus,
};
use bollard::query_parameters::ListTasksOptionsBuilder;
use bollard::{Docker, API_DEFAULT_VERSION};
use busfactory_depot_core::luggage::{pack, LuggageManifest, PackOptions};
use busfactory_depot_core::report::{
    FinalReport, LogStream, PassengerManifest, Termination, RUNNER_PATH, TRIP_ENV, URL_ENV,
};
use busfactory_depot_core::{OutcomeKind, TicketId, TripId};

const PORT: u16 = 8443;

struct Lab {
    docker: Docker,
    stub: stub::Stub,
    url: String,
    image: String,
    ca_secret: String,
}

/// A passenger's end as the manager and the coordinator saw it.
struct Ran {
    task: TaskStatus,
    reports: Vec<FinalReport>,
    /// Standard output only: the two streams are read apart, so their lines can cross.
    stdout: String,
}

impl Lab {
    async fn secret(&self, name: &str, value: &str) -> String {
        let spec = SecretSpec {
            name: Some(name.into()),
            data: Some(base64(value.as_bytes())),
            labels: Some(HashMap::from([("depot.managed".into(), "true".into())])),
            ..Default::default()
        };
        self.docker.create_secret(spec).await.unwrap().id
    }

    async fn run(
        &self,
        argv: &[&str],
        luggage: Option<&(LuggageManifest, Vec<u8>)>,
        timeout: u64,
        image: &str,
    ) -> Ran {
        let trip_id = TripId::new();
        let id = trip_id.to_string();
        let name = format!("depot-lab416-{id}-a1");
        let token = format!("{}{}", TicketId::new(), TicketId::new());
        self.stub.trips.lock().unwrap().insert(
            id.clone(),
            stub::Trip {
                token: token.clone(),
                manifest: Some(PassengerManifest {
                    ticket_id: TicketId::new(),
                    trip_id,
                    argv: argv.iter().map(|a| a.to_string()).collect(),
                    cwd: ".".into(),
                    env: BTreeMap::new(),
                    luggage: luggage.map(|(m, _)| m.digest()),
                    extra_luggage: BTreeMap::new(),
                    execution_timeout_seconds: timeout,
                    parcels: Vec::new(),
                    max_log_bytes: 1 << 20,
                    max_parcel_bytes: 1 << 20,
                    report_retry_seconds: 1800,
                    max_memory_stall_seconds: None,
                }),
                luggage: luggage.cloned(),
                ..Default::default()
            },
        );
        let token_id = self.secret(&format!("depot-token-{id}"), &token).await;
        let mount =
            |secret_name: String, secret_id: String, target: &str| TaskSpecContainerSpecSecrets {
                file: Some(TaskSpecContainerSpecFile {
                    name: Some(target.into()),
                    uid: Some("10001".into()),
                    gid: Some("10001".into()),
                    mode: Some(0o400),
                }),
                secret_id: Some(secret_id),
                secret_name: Some(secret_name),
            };
        let (cpus, memory) = (1_000_000_000, 1 << 30);
        let spec = ServiceSpec {
            name: Some(name.clone()),
            labels: Some(HashMap::from([
                ("depot.managed".into(), "true".into()),
                ("depot.fleet".into(), "lab416".into()),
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
                    image: Some(image.into()),
                    command: Some(vec![RUNNER_PATH.into()]),
                    env: Some(vec![
                        format!("{URL_ENV}={}", self.url),
                        format!("{TRIP_ENV}={id}"),
                    ]),
                    secrets: Some(vec![
                        mount(format!("depot-token-{id}"), token_id.clone(), "depot-token"),
                        mount("depot-ca-lab416".into(), self.ca_secret.clone(), "depot-ca"),
                    ]),
                    init: Some(true),
                    ..Default::default()
                }),
                resources: Some(TaskSpecResources {
                    limits: Some(Limit {
                        nano_cpus: Some(cpus),
                        memory_bytes: Some(memory),
                        pids: Some(512),
                    }),
                    reservations: Some(ResourceObject {
                        nano_cpus: Some(cpus),
                        memory_bytes: Some(memory),
                        ..Default::default()
                    }),
                    ..Default::default()
                }),
                restart_policy: Some(TaskSpecRestartPolicy {
                    condition: Some(TaskSpecRestartPolicyConditionEnum::NONE),
                    ..Default::default()
                }),
                // The other node: the coordinator and the source are on the manager.
                placement: Some(TaskSpecPlacement {
                    constraints: Some(vec!["node.labels.depot.lab==b".into()]),
                    ..Default::default()
                }),
                ..Default::default()
            }),
            ..Default::default()
        };
        self.docker.create_service(spec, None).await.unwrap();

        let filters = HashMap::from([("service", vec![name.as_str()])]);
        // A task can stay short of a final state for ever, so the last one seen is what comes back.
        let end = Instant::now() + Duration::from_secs(timeout + 240);
        let mut task = TaskStatus::default();
        loop {
            let options = ListTasksOptionsBuilder::new().filters(&filters).build();
            let status = self
                .docker
                .list_tasks(Some(options))
                .await
                .unwrap()
                .into_iter()
                .find_map(|t| t.status);
            task = status.unwrap_or(task);
            let over = matches!(
                task.state,
                Some(TaskState::COMPLETE | TaskState::FAILED | TaskState::REJECTED)
            );
            if over || Instant::now() >= end {
                break;
            }
            tokio::time::sleep(Duration::from_secs(1)).await;
        }
        self.docker.delete_service(&name).await.unwrap();
        // The task still holds the secret for a moment after the service goes.
        for _ in 0..30 {
            if self.docker.delete_secret(&token_id).await.is_ok() {
                break;
            }
            tokio::time::sleep(Duration::from_secs(1)).await;
        }
        let trips = self.stub.trips.lock().unwrap();
        let ran = Ran {
            task,
            reports: trips[&id].reports.clone(),
            stdout: trips[&id]
                .logs
                .iter()
                .filter(|c| c.stream == LogStream::Stdout)
                .map(|c| c.data.as_str())
                .collect(),
        };
        println!(
            "--- {argv:?}\ntask {:?} exit {:?} err {:?}\n{}\nreport {:?}",
            ran.task.state,
            ran.task.container_status.as_ref().and_then(|c| c.exit_code),
            ran.task.err,
            trips[&id].output(),
            ran.reports
        );
        ran
    }
}

fn base64(bytes: &[u8]) -> String {
    const TABLE: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut out = String::new();
    for chunk in bytes.chunks(3) {
        let mut word = [0u8; 4];
        word[1..=chunk.len()].copy_from_slice(chunk);
        let n = u32::from_be_bytes(word);
        for i in 0..4 {
            if i <= chunk.len() {
                out.push(TABLE[(n >> (18 - 6 * i) & 63) as usize] as char);
            } else {
                out.push('=');
            }
        }
    }
    out
}

/// A crate with a committed test that fails and an uncommitted fix, plus an untracked test. Nothing
/// is ever pushed: there is no remote.
fn fixture(root: &Path) -> (LuggageManifest, Vec<u8>) {
    let tree = root.join("tree");
    std::fs::create_dir_all(tree.join("src")).unwrap();
    std::fs::create_dir_all(tree.join("tests")).unwrap();
    std::fs::write(
        tree.join("Cargo.toml"),
        "[package]\nname = \"fixture\"\nversion = \"0.1.0\"\nedition = \"2021\"\n\n[workspace]\n",
    )
    .unwrap();
    let lib = |answer: u32| {
        format!(
            "pub fn answer() -> u32 {{\n    {answer}\n}}\n\n#[test]\nfn committed_test() {{\n    assert_eq!(answer(), 42);\n}}\n"
        )
    };
    std::fs::write(tree.join("src/lib.rs"), lib(0)).unwrap();
    let git = |args: &[&str]| {
        let ok = Command::new("git")
            .current_dir(&tree)
            .args(["-c", "user.name=t", "-c", "user.email=t@example.invalid"])
            .args(args)
            .status()
            .unwrap();
        assert!(ok.success());
    };
    git(&["init", "-q"]);
    git(&["add", "."]);
    git(&["commit", "-qm", "broken on purpose"]);
    std::fs::write(tree.join("src/lib.rs"), lib(42)).unwrap();
    std::fs::write(
        tree.join("tests/untracked.rs"),
        "#[test]\nfn untracked_test() {\n    assert_eq!(fixture::answer(), 42);\n}\n",
    )
    .unwrap();
    let archive = root.join("a.tar.zst");
    let packed = pack(
        &tree,
        &archive,
        &PackOptions {
            exclude: &[],
            limits: Default::default(),
            progress: None,
        },
    )
    .unwrap();
    (packed.manifest, std::fs::read(archive).unwrap())
}

#[tokio::test(flavor = "multi_thread")]
#[ignore = "needs the depot Swarm lab: tools/depot-lab/runner-416.sh"]
async fn cargo_runs_uncommitted_source_on_the_other_bus() {
    let var = |name: &str| std::env::var(name).unwrap_or_else(|_| panic!("{name} is not set"));
    let image = var("DEPOT_LAB_IMAGE");
    let host = var("DEPOT_LAB_HOST_IP");
    let stub = stub::serve(("0.0.0.0", PORT), Some(&host));
    let docker = Docker::connect_with_http("tcp://127.0.0.1:2375", 600, API_DEFAULT_VERSION)
        .unwrap()
        .negotiate_version()
        .await
        .unwrap();
    let mut lab = Lab {
        docker,
        url: format!("https://{host}:{PORT}"),
        image,
        ca_secret: String::new(),
        stub,
    };
    let ca = lab.stub.ca_pem.clone().unwrap();
    lab.ca_secret = lab.secret("depot-ca-lab416", &ca).await;
    let image = lab.image.clone();
    let dir = tempfile::tempdir().unwrap();
    let source = fixture(dir.path());

    let build = lab
        .run(&["cargo", "build", "--offline"], Some(&source), 300, &image)
        .await;
    assert_eq!(build.task.state, Some(TaskState::COMPLETE));
    assert_eq!(build.reports[0].outcome().outcome, OutcomeKind::Succeeded);

    let test = lab
        .run(&["cargo", "test", "--offline"], Some(&source), 300, &image)
        .await;
    assert_eq!(test.task.state, Some(TaskState::COMPLETE));
    assert_eq!(test.reports[0].outcome().outcome, OutcomeKind::Succeeded);
    assert!(test.stdout.contains("test committed_test ... ok"));
    assert!(test.stdout.contains("test untracked_test ... ok"));

    // What the passenger container has. The shell is asked for by name.
    let probe = "id -u; grep -E '^(CapEff|NoNewPrivs|Seccomp):' /proc/self/status; \
                 test -e /var/run/docker.sock && echo SOCKET; \
                 ls /dev | grep -qE '^(sda|nvme|vda)' && echo BLOCKDEV; \
                 cat /proc/self/mountinfo; env";
    let seen = lab.run(&["sh", "-c", probe], None, 60, &image).await;
    assert!(seen.stdout.starts_with("10001\n"), "not the depot user");
    assert!(seen.stdout.contains("CapEff:\t0000000000000000"));
    assert!(!seen.stdout.contains("SOCKET"));
    assert!(!seen.stdout.contains("BLOCKDEV"));
    assert!(!seen.stdout.contains("docker.sock"));
    assert!(!seen.stdout.contains("DEPOT_"));

    let exit = |ran: &Ran| ran.task.container_status.as_ref().and_then(|c| c.exit_code);
    let nonzero = lab.run(&["sh", "-c", "exit 7"], None, 60, &image).await;
    assert_eq!(exit(&nonzero), Some(7));
    assert_eq!(nonzero.reports[0].command_exit_code, Some(7));

    let slow = lab.run(&["sleep", "120"], None, 3, &image).await;
    assert_eq!(exit(&slow), Some(204));
    assert_eq!(slow.reports[0].termination, Termination::TimedOut);

    let mut corrupt = source.clone();
    let middle = corrupt.1.len() / 2;
    corrupt.1[middle] ^= 0xff;
    let corrupt = lab
        .run(&["cargo", "build"], Some(&corrupt), 60, &image)
        .await;
    assert_eq!(exit(&corrupt), Some(205));
    assert_eq!(corrupt.reports[0].termination, Termination::LuggageInvalid);

    // An image the registry does not have: the manager says so, and there is no report at all.
    let nothing = "0".repeat(64);
    let registry = image.split('/').next().unwrap();
    let missing = format!("{registry}/depot-lab/rust@sha256:{nothing}");
    let missing = lab.run(&["true"], None, 60, &missing).await;
    assert_eq!(missing.task.state, Some(TaskState::REJECTED));
    assert!(missing.reports.is_empty());

    // A registry that is not there (nothing listens on the port). No runner ever starts. Whether
    // Swarm gives up or keeps the task preparing is printed above, not relied on.
    let gone = format!("{host}:1/depot-rust@sha256:{nothing}");
    let gone = lab.run(&["true"], None, 60, &gone).await;
    assert!(!matches!(
        gone.task.state,
        Some(TaskState::STARTING | TaskState::RUNNING | TaskState::COMPLETE | TaskState::FAILED)
    ));
    assert!(gone.reports.is_empty());

    lab.docker.delete_secret(&lab.ca_secret).await.ok();
}
