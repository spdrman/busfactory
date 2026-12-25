use std::os::unix::fs::PermissionsExt;
use std::sync::{Arc, Mutex};

use async_trait::async_trait;
use busfactory_depot::bootstrap::{apply, plan, Bootstrap, Material, Step};
use busfactory_depot_core::probe::{HostShell, HostSpec};
use rustls::pki_types::pem::PemObject;
use rustls::pki_types::{CertificateDer, PrivateKeyDer, ServerName};
use tokio_rustls::{TlsAcceptor, TlsConnector};

const ADDRESS: &str = "192.168.0.10";
const NAME: &str = "higara";

fn host() -> HostSpec {
    HostSpec {
        name: NAME.into(),
        ssh: Some("rom@192.168.0.10".into()),
        address: None,
    }
}

fn bootstrap() -> Bootstrap {
    Bootstrap {
        manager: host(),
        name: NAME.into(),
        address: ADDRESS.into(),
        scratch: "/volume2/workspace/depot".into(),
        fleet: "home".into(),
        coordinator_image: "registry.local:5000/busfactory@sha256:aaaa".into(),
        registry_image: "registry:2".into(),
    }
}

fn material(dir: &std::path::Path) -> Material {
    Material::ensure(dir, NAME, ADDRESS).unwrap()
}

async fn handshake(m: &Material, ca: &str, server_name: &str) -> bool {
    let certs: Vec<CertificateDer<'static>> =
        CertificateDer::pem_slice_iter(m.server_cert.as_bytes())
            .collect::<Result<_, _>>()
            .unwrap();
    let key = PrivateKeyDer::from_pem_slice(m.server_key.0.as_bytes()).unwrap();
    let provider = Arc::new(rustls::crypto::ring::default_provider());
    let server = rustls::ServerConfig::builder_with_provider(provider.clone())
        .with_safe_default_protocol_versions()
        .unwrap()
        .with_no_client_auth()
        .with_single_cert(certs, key)
        .unwrap();
    let mut roots = rustls::RootCertStore::empty();
    for c in CertificateDer::pem_slice_iter(ca.as_bytes()) {
        roots.add(c.unwrap()).unwrap();
    }
    let client = rustls::ClientConfig::builder_with_provider(provider)
        .with_safe_default_protocol_versions()
        .unwrap()
        .with_root_certificates(roots)
        .with_no_client_auth();
    let (a, b) = tokio::io::duplex(64 * 1024);
    let acceptor = TlsAcceptor::from(Arc::new(server));
    let connector = TlsConnector::from(Arc::new(client));
    let name = ServerName::try_from(server_name.to_owned()).unwrap();
    let serving = tokio::spawn(async move { acceptor.accept(b).await.is_ok() });
    let connected = connector.connect(name, a).await;
    let served = serving.await.unwrap();
    connected.is_ok() && served
}

#[tokio::test]
async fn the_certificate_is_trusted_for_the_ip_and_the_name_and_for_nothing_else() {
    let dir = tempfile::tempdir().unwrap();
    let m = material(dir.path());
    assert!(handshake(&m, &m.ca_cert, ADDRESS).await);
    assert!(handshake(&m, &m.ca_cert, NAME).await);
    assert!(!handshake(&m, &m.ca_cert, "other").await);
    let stranger = material(tempfile::tempdir().unwrap().path());
    assert!(!handshake(&m, &stranger.ca_cert, ADDRESS).await);
}

#[test]
fn the_ca_key_and_the_token_stay_on_the_client_in_private_files_and_survive_a_second_run() {
    let dir = tempfile::tempdir().unwrap();
    let first = material(dir.path());
    for private in ["ca.key", "server.key", "token"] {
        let mode = std::fs::metadata(dir.path().join(private))
            .unwrap()
            .permissions()
            .mode();
        assert_eq!(mode & 0o777, 0o600, "{private}");
    }
    let second = material(dir.path());
    assert_eq!(first.token.0, second.token.0);
    assert_eq!(first.ca_cert, second.ca_cert);
    assert_eq!(first.server_cert, second.server_cert);
    assert!(first.token.0.len() >= 32);
}

#[test]
fn a_secret_is_never_in_a_command_a_debug_print_or_the_steps_that_run_off_the_manager() {
    let dir = tempfile::tempdir().unwrap();
    let m = material(dir.path());
    let ca_key = std::fs::read_to_string(dir.path().join("ca.key")).unwrap();
    let steps = plan(&bootstrap(), &m);
    let shown = format!("{steps:?} {m:?}");
    let commands: String = steps.iter().map(|s| s.command.clone()).collect();
    for secret in [m.token.0.as_str(), m.server_key.0.as_str(), ca_key.as_str()] {
        assert!(!shown.contains(secret.trim()));
        assert!(!commands.contains(secret.trim()));
    }
    let inputs: Vec<&str> = steps
        .iter()
        .filter_map(|s| s.input.as_ref().map(|i| i.0.as_str()))
        .collect();
    assert!(
        !inputs.iter().any(|i| i.contains(ca_key.trim())),
        "the CA key never goes to the manager"
    );
    assert!(
        inputs.iter().any(|i| i.contains(m.token.0.as_str())),
        "the tokens file carries the token"
    );
}

fn find<'a>(steps: &'a [Step], name: &str) -> &'a Step {
    steps
        .iter()
        .find(|s| s.name == name)
        .unwrap_or_else(|| panic!("no step {name}"))
}

#[test]
fn the_plan_runs_everything_in_containers_and_writes_private_files_with_a_tight_umask() {
    let dir = tempfile::tempdir().unwrap();
    let steps = plan(&bootstrap(), &material(dir.path()));
    let names: Vec<&str> = steps.iter().map(|s| s.name.as_str()).collect();
    assert_eq!(
        names,
        [
            "manager",
            "directories",
            "ca.crt",
            "server.crt",
            "server.key",
            "tokens.json",
            "guard.token",
            "config.toml",
            "registry",
            "coordinator",
            "registry running",
            "coordinator running"
        ]
    );
    assert_eq!(find(&steps, "manager").expect.as_deref(), Some("true"));
    for write in ["server.key", "tokens.json"] {
        let step = find(&steps, write);
        assert!(step.command.contains("umask 077"), "{write}");
        assert!(
            step.command.contains("/volume2/workspace/depot:/d"),
            "{write}"
        );
        assert!(step.command.starts_with("docker run --rm -i "), "{write}");
    }
    for step in &steps {
        let is_docker = step.command.starts_with("docker ");
        assert!(is_docker, "{}: {}", step.name, step.command);
    }
}

#[test]
fn the_coordinator_gets_the_socket_the_scratch_directory_and_the_same_certificate_as_the_registry()
{
    let dir = tempfile::tempdir().unwrap();
    let steps = plan(&bootstrap(), &material(dir.path()));
    let coordinator = &find(&steps, "coordinator").command;
    assert!(coordinator.contains("-v /var/run/docker.sock:/var/run/docker.sock"));
    assert!(coordinator.contains("-v /volume2/workspace/depot:/depot"));
    assert!(coordinator.contains("-p 8787:8787"));
    assert!(coordinator.contains("registry.local:5000/busfactory@sha256:aaaa"));
    assert!(coordinator.contains("--restart unless-stopped"));
    let registry = &find(&steps, "registry").command;
    assert!(registry.contains("-p 5000:5000"));
    assert!(registry.contains("REGISTRY_HTTP_TLS_CERTIFICATE=/certs/server.crt"));
    assert!(registry.contains("REGISTRY_HTTP_TLS_KEY=/certs/server.key"));
    assert!(registry.contains("/volume2/workspace/depot/tls:/certs:ro"));
    let config = &find(&steps, "config.toml").input.as_ref().unwrap().0;
    for line in [
        "listen = \"0.0.0.0:8787\"",
        "state_dir = \"/depot/state\"",
        "tls_cert = \"/depot/tls/server.crt\"",
        "tls_key = \"/depot/tls/server.key\"",
        "tokens_file = \"/depot/tokens.json\"",
        "bus_url = \"https://higara:8787\"",
        "bus_ca = \"/depot/tls/ca.crt\"",
        "name = \"home\"",
        "[buses.higara]",
        "role = \"control\"",
    ] {
        assert!(config.contains(line), "{line}\n{config}");
    }
    let parsed = busfactory_depot_core::config::DepotConfig::parse(config).unwrap();
    assert_eq!(parsed.fleet.name, "home");
}

#[derive(Default)]
struct Recorder {
    runs: Mutex<Vec<(String, Option<String>)>>,
    fail_on: Option<&'static str>,
    answers: Vec<(&'static str, &'static str)>,
}

#[async_trait]
impl HostShell for Recorder {
    async fn run(&self, host: &HostSpec, command: &str) -> Result<String, String> {
        self.run_with_input(host, command, "").await
    }

    async fn run_with_input(
        &self,
        _host: &HostSpec,
        command: &str,
        input: &str,
    ) -> Result<String, String> {
        self.runs.lock().unwrap().push((
            command.to_owned(),
            (!input.is_empty()).then(|| input.to_owned()),
        ));
        if self.fail_on.is_some_and(|f| command.contains(f)) {
            return Err("boom".into());
        }
        Ok(self
            .answers
            .iter()
            .find(|(c, _)| command.contains(c))
            .map_or("", |(_, a)| a)
            .to_owned())
    }

    async fn tcp_open(&self, _address: &str, _port: u16) -> bool {
        true
    }
}

fn recorder() -> Recorder {
    Recorder {
        answers: vec![
            ("ControlAvailable", "true\n"),
            ("depot-registry", "true\n"),
            ("depot-coordinator", "true\n"),
        ],
        ..Recorder::default()
    }
}

#[tokio::test]
async fn apply_runs_the_steps_in_order_and_hands_the_input_to_the_step_that_owns_it() {
    let dir = tempfile::tempdir().unwrap();
    let steps = plan(&bootstrap(), &material(dir.path()));
    let shell = recorder();
    let done = apply(&shell, &host(), &steps).await.unwrap();
    assert_eq!(done.len(), steps.len());
    let runs = shell.runs.lock().unwrap();
    assert_eq!(runs.len(), steps.len());
    for (step, (command, input)) in steps.iter().zip(runs.iter()) {
        assert_eq!(&step.command, command);
        assert_eq!(
            step.input.as_ref().map(|i| i.0.clone()),
            *input,
            "{}",
            step.name
        );
    }
}

#[tokio::test]
async fn apply_stops_at_the_first_failure_and_says_what_was_done_without_leaking_input() {
    let dir = tempfile::tempdir().unwrap();
    let m = material(dir.path());
    let steps = plan(&bootstrap(), &m);
    let shell = Recorder {
        fail_on: Some("tokens.json"),
        ..recorder()
    };
    let failure = apply(&shell, &host(), &steps).await.unwrap_err();
    assert_eq!(failure.step, "tokens.json");
    assert_eq!(
        failure.done,
        [
            "manager",
            "directories",
            "ca.crt",
            "server.crt",
            "server.key"
        ]
    );
    assert!(failure.why.contains("boom"));
    assert!(!format!("{failure:?}").contains(m.token.0.as_str()));
    assert_eq!(shell.runs.lock().unwrap().len(), 6);
}

#[tokio::test]
async fn a_manager_that_is_not_a_swarm_manager_stops_everything_before_a_file_is_written() {
    let dir = tempfile::tempdir().unwrap();
    let steps = plan(&bootstrap(), &material(dir.path()));
    let shell = Recorder {
        answers: vec![("ControlAvailable", "false\n")],
        ..Recorder::default()
    };
    let failure = apply(&shell, &host(), &steps).await.unwrap_err();
    assert_eq!(failure.step, "manager");
    assert!(failure.done.is_empty());
    assert_eq!(shell.runs.lock().unwrap().len(), 1);
}

#[test]
fn the_guard_token_is_made_once_kept_private_and_survives_a_second_run_667() {
    let dir = tempfile::tempdir().unwrap();
    let first = material(dir.path());
    let mode = std::fs::metadata(dir.path().join("guard-token"))
        .unwrap()
        .permissions()
        .mode();
    assert_eq!(mode & 0o777, 0o600);
    assert!(first.guard_token.0.len() >= 32);
    assert_ne!(first.guard_token.0, first.token.0);
    assert_eq!(first.guard_token.0, material(dir.path()).guard_token.0);
}

#[test]
fn the_tokens_file_carries_a_load_only_guard_and_the_state_dir_gets_the_same_token_667() {
    let dir = tempfile::tempdir().unwrap();
    let m = material(dir.path());
    let steps = plan(&bootstrap(), &m);
    let tokens = &find(&steps, "tokens.json").input.as_ref().unwrap().0;
    let file: serde_json::Value = serde_json::from_str(tokens).unwrap();
    let guard = file["tokens"]
        .as_array()
        .unwrap()
        .iter()
        .find(|t| t["principal"] == "guard")
        .expect("a guard entry");
    assert_eq!(guard["token"], m.guard_token.0.as_str());
    assert_eq!(guard["load_only"], true);
    assert_ne!(guard["operator"], true);
    let written = find(&steps, "guard.token");
    assert_eq!(written.input.as_ref().unwrap().0, m.guard_token.0);
    assert!(
        written.command.contains("umask 077") && written.command.contains("/d/state/guard.token"),
        "{}",
        written.command
    );
    let shown = format!("{steps:?} {m:?}");
    assert!(!shown.contains(&m.guard_token.0));
}
