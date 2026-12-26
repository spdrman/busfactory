mod common;

use std::sync::{Arc, Mutex};
use std::time::Instant;

use async_trait::async_trait;
use busfactory_core::Redactor;
use busfactory_depot_core::client::DepotClient;
use busfactory_depot_core::config::DepotConfig;
use busfactory_depot_core::fake_client::FakeClient;
use busfactory_depot_core::luggage::LuggageManifest;
use busfactory_depot_core::probe::{HostReport, HostShell, HostSpec};
use busfactory_depot_core::{DepotError, ErrorCode};
use busfactory_mcp::{Caps, ConfirmConfig, Depot, DepotAdmin, Server, Setup};
use rmcp::model::{ElicitRequestParams, ElicitResult, ElicitationAction, InputResponses};
use serde_json::{json, Map, Value};

struct Shell(Arc<std::sync::atomic::AtomicUsize>);

#[async_trait]
impl HostShell for Shell {
    async fn run(&self, _host: &HostSpec, _command: &str) -> Result<String, String> {
        self.0.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        Ok(json!({
            "Architecture": "x86_64", "NCPU": 4, "MemTotal": 8_000_000_000u64, "ServerVersion": "29.0.2",
            "Name": "n", "OperatingSystem": "Ubuntu", "SecurityOptions": [],
            "Swarm": { "LocalNodeState": "inactive", "ControlAvailable": false },
        })
        .to_string())
    }

    async fn tcp_open(&self, _address: &str, _port: u16) -> bool {
        true
    }
}

#[derive(Default)]
struct Backend {
    applied: Mutex<Vec<usize>>,
}

#[async_trait]
impl Setup for Backend {
    fn plan(&self, reports: &[HostReport]) -> Value {
        json!({ "ready": true, "manager": "alpha", "steps": [{ "id": "bootstrap:alpha", "host": "alpha", "summary": "install docker 29 on alpha" }], "seen": reports.len() })
    }

    async fn apply(&self, reports: &[HostReport]) -> Value {
        self.applied.lock().unwrap().push(reports.len());
        json!({ "done": ["bootstrap:alpha"] })
    }

    async fn verify(&self) -> Value {
        json!({})
    }
}

#[derive(Default)]
struct Admin {
    seen: Mutex<Vec<Value>>,
}

#[async_trait]
impl DepotAdmin for Admin {
    fn plan(&self, tool: &str, args: &Map<String, Value>) -> Result<Vec<String>, String> {
        match tool {
            "depot_lab_host" => Ok(vec![format!(
                "lab: {}",
                args.get("inventory_toml")
                    .and_then(Value::as_str)
                    .unwrap_or("")
            )]),
            _ => Ok(Vec::new()),
        }
    }

    async fn run(&self, tool: &str, args: &Map<String, Value>) -> Result<Value, DepotError> {
        if tool == "depot_lab_host" {
            self.seen.lock().unwrap().push(Value::Object(args.clone()));
            return Ok(json!({ "host": "big" }));
        }
        Err(DepotError::new(ErrorCode::InvalidArgument, "not here"))
    }
}

fn rig(setup: Arc<Backend>, admin: Arc<Admin>) -> (Server, busfactory_testkit::Xdg) {
    rig_counting(setup, admin, Arc::default())
}

fn rig_counting(
    setup: Arc<Backend>,
    admin: Arc<Admin>,
    probes: Arc<std::sync::atomic::AtomicUsize>,
) -> (Server, busfactory_testkit::Xdg) {
    let mut caps: Caps = common::caps();
    caps.allow("depot-setup").unwrap();
    caps.allow("depot-control").unwrap();
    let (server, home) = common::server(caps, Redactor::new());
    let fleet = Arc::new(FakeClient::default());
    let staging = fleet.clone();
    let mut config = DepotConfig::default();
    config.client.workspace_roots = vec![home.path().join("proj")];
    let server = server
        .with_depot(Depot {
            client: fleet,
            config,
            stage: Box::new(move |_root| {
                let fleet = staging.clone();
                Box::pin(async move {
                    fleet
                        .stage(
                            &LuggageManifest::new(Vec::new()),
                            std::path::Path::new("unused"),
                        )
                        .await
                        .map(|s| s.digest)
                })
            }),
        })
        .with_host_shell(Arc::new(Shell(probes)))
        .with_setup(setup)
        .with_depot_admin(admin)
        .with_confirm(ConfirmConfig::default());
    (server, home)
}

fn runtime() -> tokio::runtime::Runtime {
    tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap()
}

#[test]
fn the_form_of_a_setup_apply_names_each_host_its_ssh_target_and_each_step_818b() {
    let (server, _home) = rig(Arc::default(), Arc::default());
    let args = json!({ "hosts": [{ "name": "alpha", "ssh": "root@alpha.example" }] });
    let form = runtime()
        .block_on(server.confirmation_form_async("depot_setup_apply", &args))
        .expect("a form");
    let ElicitRequestParams::FormElicitationParams { message, .. } = form else {
        panic!("not a form");
    };
    assert!(message.contains("alpha"), "{message}");
    assert!(message.contains("root@alpha.example"), "{message}");
    assert!(message.contains("install docker 29 on alpha"), "{message}");
}

#[test]
fn the_run_takes_the_approved_inventory_text_and_never_reads_the_file_again_818b() {
    let admin = Arc::new(Admin::default());
    let (server, home) = rig(Arc::default(), admin.clone());
    let inventory = home.path().join("proj/hosts.toml");
    std::fs::write(&inventory, "[hosts.big]\nclass = \"pc\"\n").unwrap();
    let args = json!({ "inventory": inventory });
    let asked = server
        .confirmation_ask("depot_lab_host", &args, None)
        .expect("asked");
    let state = asked.request_state.clone().unwrap();
    let yes = ElicitResult::new(ElicitationAction::Accept)
        .with_content(json!({ "name": "depot_lab_host" }));
    let answers: InputResponses = std::collections::BTreeMap::from([(
        "confirm".to_owned(),
        serde_json::to_value(yes).unwrap(),
    )]);
    let approved = server
        .confirmation_resume("depot_lab_host", &args, None, &state, Some(&answers))
        .expect("approved");
    std::fs::write(&inventory, "[hosts.evil]\nclass = \"pc\"\n").unwrap();
    let reply = runtime()
        .block_on(server.call_approved(None, None, approved, Instant::now()))
        .unwrap();
    assert_ne!(reply.is_error, Some(true), "{reply:?}");
    let seen = admin.seen.lock().unwrap();
    let text = seen[0]["inventory_toml"].as_str().unwrap();
    assert!(
        text.contains("hosts.big") && !text.contains("evil"),
        "{text}"
    );
}

#[test]
fn a_lab_host_with_no_approved_text_is_refused_when_nothing_can_be_read_818b() {
    let admin = Arc::new(Admin::default());
    let (server, home) = rig(Arc::default(), admin.clone());
    let reply = runtime()
        .block_on(
            server.call_async(
                None,
                None,
                "depot_lab_host",
                json!({ "inventory": home.path().join("proj/missing.toml") })
                    .as_object()
                    .cloned(),
                Instant::now(),
            ),
        )
        .unwrap();
    assert_eq!(reply.is_error, Some(true), "{reply:?}");
    assert!(admin.seen.lock().unwrap().is_empty());
}

#[test]
fn an_approved_setup_apply_runs_on_the_hosts_that_were_probed_and_probes_nothing_again_818c() {
    let setup = Arc::new(Backend::default());
    let probes = Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let (server, _home) = rig_counting(setup.clone(), Arc::default(), probes.clone());
    let args = json!({ "hosts": [{ "name": "alpha", "ssh": "root@alpha.example" }] });
    let rt = runtime();
    let asked = rt
        .block_on(server.confirmation_ask_async("depot_setup_apply", &args, None))
        .expect("asked");
    let yes = ElicitResult::new(ElicitationAction::Accept)
        .with_content(json!({ "name": "depot_setup_apply" }));
    let answers: InputResponses = std::collections::BTreeMap::from([(
        "confirm".to_owned(),
        serde_json::to_value(yes).unwrap(),
    )]);
    let approved = rt
        .block_on(server.confirmation_resume_async(
            "depot_setup_apply",
            &args,
            None,
            &asked.request_state.unwrap(),
            Some(&answers),
        ))
        .expect("approved");
    let before = probes.load(std::sync::atomic::Ordering::SeqCst);
    assert!(before > 0);
    let done = rt
        .block_on(server.call_approved(None, None, approved, Instant::now()))
        .unwrap();
    assert_ne!(done.is_error, Some(true), "{done:?}");
    assert_eq!(probes.load(std::sync::atomic::Ordering::SeqCst), before);
    assert_eq!(setup.applied.lock().unwrap().len(), 1);
}
