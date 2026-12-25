use std::collections::BTreeMap;

use async_trait::async_trait;
use busfactory_depot_core::probe::{
    probe_host, Daemon, HostShell, HostSpec, Runtime, SwarmRole, INFO_COMMAND,
};
use busfactory_depot_core::Arch;
use serde_json::json;

#[derive(Default)]
struct Fake {
    info: BTreeMap<String, Result<String, String>>,
    open: Vec<u16>,
}

#[async_trait]
impl HostShell for Fake {
    async fn run(&self, host: &HostSpec, command: &str) -> Result<String, String> {
        assert_eq!(command, INFO_COMMAND);
        self.info
            .get(&host.name)
            .cloned()
            .unwrap_or_else(|| Err("no such host".into()))
    }

    async fn tcp_open(&self, _address: &str, port: u16) -> bool {
        self.open.contains(&port)
    }
}

fn spec(name: &str) -> HostSpec {
    HostSpec {
        name: name.into(),
        ssh: Some(format!("rom@{name}")),
        address: None,
    }
}

fn info(
    arch: &str,
    version: &str,
    swarm: &str,
    control: bool,
    security: &[&str],
    os: &str,
    name: &str,
) -> String {
    json!({
        "Architecture": arch,
        "NCPU": 8,
        "MemTotal": 16_000_000_000u64,
        "ServerVersion": version,
        "Name": name,
        "OperatingSystem": os,
        "SecurityOptions": security,
        "Swarm": { "LocalNodeState": swarm, "ControlAvailable": control },
    })
    .to_string()
}

fn fake(name: &str, answer: Result<String, String>) -> Fake {
    Fake {
        info: BTreeMap::from([(name.to_owned(), answer)]),
        open: vec![2377, 7946, 5000, 8787],
    }
}

#[tokio::test]
async fn an_amd64_rootful_native_manager_is_described_in_full() {
    let shell = fake(
        "mars",
        Ok(info(
            "x86_64",
            "29.1.3",
            "active",
            true,
            &["name=seccomp,profile=builtin"],
            "Ubuntu 24.04",
            "mars",
        )),
    );
    let r = probe_host(&shell, &spec("mars")).await;
    assert!(r.reachable, "{r:?}");
    assert_eq!(r.arch, Some(Arch::Amd64));
    assert_eq!(r.cpus, Some(8));
    assert_eq!(r.memory_bytes, Some(16_000_000_000));
    assert_eq!(r.docker_version.as_deref(), Some("29.1.3"));
    assert_eq!(r.docker_supported, Some(true));
    assert_eq!(r.daemon, Some(Daemon::Rootful));
    assert_eq!(r.runtime, Some(Runtime::Native));
    assert_eq!(r.swarm, Some(SwarmRole::Manager));
}

#[tokio::test]
async fn rootless_is_read_from_the_security_options_of_the_daemon_in_use() {
    let shell = fake(
        "mars",
        Ok(info(
            "x86_64",
            "29.0.0",
            "inactive",
            false,
            &["name=seccomp,profile=builtin", "name=rootless"],
            "Ubuntu",
            "mars",
        )),
    );
    let r = probe_host(&shell, &spec("mars")).await;
    assert_eq!(r.daemon, Some(Daemon::Rootless));
    assert_eq!(r.swarm, Some(SwarmRole::Inactive));
}

#[tokio::test]
async fn a_worker_bus_is_not_a_manager() {
    let shell = fake(
        "w",
        Ok(info(
            "aarch64",
            "29.0.0",
            "active",
            false,
            &[],
            "Ubuntu",
            "w",
        )),
    );
    let r = probe_host(&shell, &spec("w")).await;
    assert_eq!(r.swarm, Some(SwarmRole::Worker));
    assert_eq!(r.arch, Some(Arch::Arm64));
}

#[tokio::test]
async fn docker_older_than_29_is_reported_unsupported_and_a_prerelease_of_29_is_supported() {
    for (version, supported) in [
        ("28.5.1", false),
        ("27.0.0", false),
        ("29.0.0-rc.1", true),
        ("30.1.0", true),
    ] {
        let shell = fake(
            "h",
            Ok(info(
                "x86_64",
                version,
                "inactive",
                false,
                &[],
                "Ubuntu",
                "h",
            )),
        );
        let r = probe_host(&shell, &spec("h")).await;
        assert_eq!(r.docker_supported, Some(supported), "{version}");
    }
}

#[tokio::test]
async fn colima_and_docker_desktop_are_told_apart_from_a_native_daemon() {
    let colima = fake(
        "m",
        Ok(info(
            "aarch64",
            "29.0.0",
            "inactive",
            false,
            &[],
            "Ubuntu 24.04",
            "colima",
        )),
    );
    assert_eq!(
        probe_host(&colima, &spec("m")).await.runtime,
        Some(Runtime::Colima)
    );
    let desktop = fake(
        "m",
        Ok(info(
            "aarch64",
            "29.0.0",
            "inactive",
            false,
            &[],
            "Docker Desktop",
            "docker-desktop",
        )),
    );
    assert_eq!(
        probe_host(&desktop, &spec("m")).await.runtime,
        Some(Runtime::DockerDesktop)
    );
}

#[tokio::test]
async fn an_architecture_busfactory_does_not_run_passengers_for_is_a_problem_not_a_guess() {
    let shell = fake(
        "h",
        Ok(info(
            "s390x",
            "29.0.0",
            "inactive",
            false,
            &[],
            "Ubuntu",
            "h",
        )),
    );
    let r = probe_host(&shell, &spec("h")).await;
    assert!(r.reachable);
    assert_eq!(r.arch, None);
    assert!(r.problem.unwrap().contains("s390x"));
}

#[tokio::test]
async fn a_host_that_cannot_be_reached_says_why_and_still_has_its_ports_checked() {
    let shell = fake(
        "h",
        Err("ssh: connect to host h port 22: Connection refused".into()),
    );
    let r = probe_host(&shell, &spec("h")).await;
    assert!(!r.reachable);
    assert!(r.problem.unwrap().contains("Connection refused"));
    assert_eq!(r.arch, None);
    assert_eq!(r.docker_supported, None);
    assert_eq!(r.ports.len(), 5);
}

#[tokio::test]
async fn an_answer_that_is_not_json_is_a_problem_on_a_reachable_host() {
    let shell = fake(
        "h",
        Ok("permission denied while trying to connect to the docker API".into()),
    );
    let r = probe_host(&shell, &spec("h")).await;
    assert!(!r.reachable);
    assert!(r.problem.is_some());
}

#[tokio::test]
async fn the_five_ports_are_checked_and_the_udp_one_is_not_guessed() {
    let shell = Fake {
        info: BTreeMap::from([(
            "h".to_owned(),
            Ok(info(
                "x86_64",
                "29.0.0",
                "inactive",
                false,
                &[],
                "Ubuntu",
                "h",
            )),
        )]),
        open: vec![2377, 5000],
    };
    let r = probe_host(&shell, &spec("h")).await;
    let seen: Vec<(u16, &str, Option<bool>)> = r
        .ports
        .iter()
        .map(|p| (p.port, p.protocol, p.open))
        .collect();
    assert_eq!(
        seen,
        vec![
            (2377, "tcp", Some(true)),
            (7946, "tcp", Some(false)),
            (4789, "udp", None),
            (5000, "tcp", Some(true)),
            (8787, "tcp", Some(false)),
        ]
    );
}

#[test]
fn a_host_spec_is_checked_before_anything_is_run() {
    let ok = |name: &str, ssh: Option<&str>, address: Option<&str>| {
        HostSpec {
            name: name.into(),
            ssh: ssh.map(Into::into),
            address: address.map(Into::into),
        }
        .validate()
    };
    assert!(ok("mars", Some("rom@mars.local"), None).is_ok());
    assert!(ok("local", None, None).is_ok());
    assert!(ok("", None, None).is_err());
    assert!(ok("has space", None, None).is_err());
    assert!(ok("mars", Some("-oProxyCommand=touch /tmp/x"), None).is_err());
    assert!(ok("mars", Some("rom@mars; rm"), None).is_err());
    assert!(ok("mars", Some("rom@mars"), Some("-bad")).is_err());
    assert!(ok(&"n".repeat(65), None, None).is_err());
}

#[tokio::test]
async fn the_data_root_of_the_daemon_that_answered_is_reported_so_two_daemons_on_one_host_are_told_apart(
) {
    let mut rootless = info(
        "x86_64",
        "29.0.0",
        "inactive",
        false,
        &["name=rootless"],
        "Ubuntu",
        "mars",
    );
    rootless = rootless.replace(
        "\"Name\"",
        "\"DockerRootDir\":\"/home/rom/.local/share/docker\",\"Name\"",
    );
    let shell = fake("mars", Ok(rootless));
    let r = probe_host(&shell, &spec("mars")).await;
    assert_eq!(
        r.docker_root_dir.as_deref(),
        Some("/home/rom/.local/share/docker")
    );
}
