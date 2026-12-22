use std::sync::Mutex;

use async_trait::async_trait;
use busfactory_devq::bootstrap::{apply, Step};
use busfactory_devq::trust::{plan, Node, Trust};
use busfactory_devq_core::probe::{Daemon, HostShell, HostSpec, Runtime};

const REGISTRY: &str = "higara:5000";
const DIGEST: &str =
    "higara:5000/devq-rust@sha256:0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef";
const CA: &str = "-----BEGIN CERTIFICATE-----\nMIIBfake\n-----END CERTIFICATE-----\n";

fn node(daemon: Daemon, runtime: Runtime) -> Node {
    Node {
        host: HostSpec {
            name: "mars".into(),
            ssh: Some("rom@mars".into()),
            address: None,
        },
        daemon,
        runtime,
    }
}

fn trust() -> Trust {
    Trust {
        registry: REGISTRY.into(),
        ca_pem: CA.into(),
        verify_ref: DIGEST.into(),
    }
}

fn steps(daemon: Daemon, runtime: Runtime) -> Vec<Step> {
    plan(&trust(), &node(daemon, runtime)).unwrap()
}

fn by_name<'a>(steps: &'a [Step], name: &str) -> &'a Step {
    steps
        .iter()
        .find(|s| s.name == name)
        .unwrap_or_else(|| panic!("no step {name}"))
}

#[test]
fn a_rootful_daemon_reads_etc_docker_certs_d_and_the_file_is_written_by_a_container() {
    let s = steps(Daemon::Rootful, Runtime::Native);
    let install = by_name(&s, "ca.crt");
    assert!(install.command.starts_with("docker run --rm -i "));
    assert!(install.command.contains("-v /etc/docker/certs.d:/c"));
    assert!(install.command.contains("/c/higara:5000/ca.crt"));
    assert_eq!(install.input.as_ref().unwrap().0, CA);
}

#[test]
fn a_rootless_daemon_reads_the_config_directory_of_its_user_not_etc() {
    let s = steps(Daemon::Rootless, Runtime::Native);
    let install = by_name(&s, "ca.crt");
    assert!(install.command.contains("$HOME/.config/docker"));
    assert!(install.command.contains("/c/certs.d/higara:5000/ca.crt"));
    assert!(!install.command.contains("/etc/docker"));
}

#[test]
fn docker_desktop_reads_the_certs_d_of_the_docker_directory_in_the_home_of_the_user() {
    let s = steps(Daemon::Rootful, Runtime::DockerDesktop);
    let install = by_name(&s, "ca.crt");
    assert!(install
        .command
        .contains("$HOME/.docker/certs.d/higara:5000"));
    assert!(!install.command.contains("docker run"));
    assert!(install.command.contains("umask 022"));
}

#[test]
fn colima_gets_the_file_inside_its_vm() {
    let s = steps(Daemon::Rootful, Runtime::Colima);
    let install = by_name(&s, "ca.crt");
    assert!(install.command.starts_with("colima ssh -- sudo sh -c "));
    assert!(install
        .command
        .contains("/etc/docker/certs.d/higara:5000/ca.crt"));
}

#[test]
fn the_certificate_goes_on_stdin_and_the_last_step_pulls_the_pinned_digest() {
    for (daemon, runtime) in [
        (Daemon::Rootful, Runtime::Native),
        (Daemon::Rootless, Runtime::Native),
        (Daemon::Rootful, Runtime::DockerDesktop),
        (Daemon::Rootful, Runtime::Colima),
    ] {
        let s = steps(daemon, runtime);
        assert!(s
            .iter()
            .all(|step| !step.command.contains("BEGIN CERTIFICATE")));
        assert_eq!(s.last().unwrap().name, "pull");
        assert_eq!(
            s.last().unwrap().command,
            format!("docker pull -q {DIGEST}")
        );
    }
}

#[test]
fn a_tag_or_a_foreign_registry_cannot_be_the_verification() {
    for bad in [
        "higara:5000/devq-rust:1",
        "other:5000/devq-rust@sha256:0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef",
        "higara:5000/devq-rust@sha256:short",
        "higara:5000/devq-rust@sha256:0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef; rm -rf x",
    ] {
        let t = Trust { verify_ref: bad.into(), ..trust() };
        assert!(plan(&t, &node(Daemon::Rootful, Runtime::Native)).is_err(), "{bad}");
    }
    let t = Trust {
        registry: "higara:5000; x".into(),
        ..trust()
    };
    assert!(plan(&t, &node(Daemon::Rootful, Runtime::Native)).is_err());
}

#[test]
fn the_first_step_asks_the_daemon_in_use_which_kind_it_is() {
    let rootless = steps(Daemon::Rootless, Runtime::Native);
    assert_eq!(rootless[0].name, "daemon");
    assert!(rootless[0].command.starts_with("docker info --format "));
    assert_eq!(rootless[0].expect.as_deref(), Some("rootless"));
    let rootful = steps(Daemon::Rootful, Runtime::Native);
    assert_eq!(rootful[0].expect.as_deref(), Some(""));
}

struct Daemons {
    answer: &'static str,
    runs: Mutex<Vec<String>>,
}

#[async_trait]
impl HostShell for Daemons {
    async fn run(&self, host: &HostSpec, command: &str) -> Result<String, String> {
        self.run_with_input(host, command, "").await
    }

    async fn run_with_input(
        &self,
        _host: &HostSpec,
        command: &str,
        _input: &str,
    ) -> Result<String, String> {
        self.runs.lock().unwrap().push(command.to_owned());
        Ok(if command.starts_with("docker info") {
            self.answer.to_owned()
        } else {
            String::new()
        })
    }

    async fn tcp_open(&self, _address: &str, _port: u16) -> bool {
        true
    }
}

#[tokio::test]
async fn a_socket_that_belongs_to_the_other_daemon_stops_before_any_file_is_written() {
    let s = steps(Daemon::Rootful, Runtime::Native);
    let shell = Daemons {
        answer: "rootless\n",
        runs: Mutex::default(),
    };
    let failure = apply(&shell, &node(Daemon::Rootful, Runtime::Native).host, &s)
        .await
        .unwrap_err();
    assert_eq!(failure.step, "daemon");
    assert_eq!(shell.runs.lock().unwrap().len(), 1);

    let right = Daemons {
        answer: "",
        runs: Mutex::default(),
    };
    let done = apply(&right, &node(Daemon::Rootful, Runtime::Native).host, &s)
        .await
        .unwrap();
    assert_eq!(done, ["daemon", "ca.crt", "pull"]);
}
