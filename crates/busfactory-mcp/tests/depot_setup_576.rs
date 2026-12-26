mod common;

use std::sync::{Arc, Mutex};
use std::time::Instant;

use async_trait::async_trait;
use busfactory_core::Redactor;
use busfactory_depot_core::client::DepotClient;
use busfactory_depot_core::config::DepotConfig;
use busfactory_depot_core::fake_client::FakeClient;
use busfactory_depot_core::luggage::LuggageManifest;
use busfactory_depot_core::probe::{HostReport, HostShell, HostSpec, INFO_COMMAND};
use busfactory_mcp::{Caps, Depot, Server, Setup};
use rmcp::model::CallToolResult;
use rmcp::ErrorData;
use serde_json::{json, Value};

struct Shell;

#[async_trait]
impl HostShell for Shell {
    async fn run(&self, _host: &HostSpec, command: &str) -> Result<String, String> {
        assert_eq!(command, INFO_COMMAND);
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
    calls: Mutex<Vec<String>>,
}

#[async_trait]
impl Setup for Backend {
    fn plan(&self, reports: &[HostReport]) -> Value {
        self.calls
            .lock()
            .unwrap()
            .push(format!("plan {}", reports.len()));
        json!({ "steps": [{ "id": "bootstrap:a" }], "hosts_seen": reports.len() })
    }

    async fn apply(&self, reports: &[HostReport]) -> Value {
        self.calls
            .lock()
            .unwrap()
            .push(format!("apply {}", reports.len()));
        json!({ "done": ["bootstrap:a"] })
    }

    async fn verify(&self) -> Value {
        self.calls.lock().unwrap().push("verify".into());
        json!({ "rows": [{ "bus": "a", "ran": true }] })
    }
}

fn server(depot_setup: bool, backend: Arc<Backend>) -> (Server, busfactory_testkit::Xdg) {
    let mut caps: Caps = common::caps();
    if depot_setup {
        caps.allow("depot-setup").unwrap();
    }
    let (server, home) = common::server(caps, Redactor::new());
    let fleet = Arc::new(FakeClient::default());
    let staging = fleet.clone();
    let server = server
        .with_depot(Depot {
            client: fleet,
            config: DepotConfig::default(),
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
        .with_host_shell(Arc::new(Shell))
        .with_setup(backend)
        .with_confirm(busfactory_mcp::ConfirmConfig {
            elicit: false,
            ..busfactory_mcp::ConfirmConfig::default()
        });
    (server, home)
}

fn call(server: &Server, tool: &str, args: Value) -> Result<CallToolResult, ErrorData> {
    tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap()
        .block_on(server.call_async(None, None, tool, args.as_object().cloned(), Instant::now()))
}

const SETUP_TOOLS: [&str; 3] = [
    "depot_setup_plan",
    "depot_setup_apply",
    "depot_setup_verify",
];

#[test]
fn the_setup_tools_are_off_until_the_keyboard_switches_the_capability_on() {
    let (off, _h) = server(false, Arc::default());
    for name in SETUP_TOOLS {
        assert!(!off.tools().iter().any(|t| t.name == name), "{name}");
    }
    let (on, _h) = server(true, Arc::default());
    for name in SETUP_TOOLS {
        assert!(on.tools().iter().any(|t| t.name == name), "{name}");
    }
}

#[test]
fn a_client_cannot_switch_the_setup_capability_on_for_itself() {
    assert!(!busfactory_core::mcp_caps::client_can("depot-setup"));
    assert!(busfactory_core::mcp_caps::ALL.contains(&"depot-setup"));
}

#[test]
fn plan_is_read_only_apply_is_not_and_none_of_them_is_idempotent_by_accident() {
    let (server, _h) = server(true, Arc::default());
    let tools = server.tools();
    let hint = |name: &str| {
        tools
            .iter()
            .find(|t| t.name == name)
            .unwrap()
            .annotations
            .clone()
            .unwrap()
    };
    assert_eq!(hint("depot_setup_plan").read_only_hint, Some(true));
    assert_eq!(hint("depot_setup_verify").read_only_hint, Some(false));
    assert_eq!(hint("depot_setup_apply").read_only_hint, Some(false));
    assert_eq!(hint("depot_setup_plan").idempotent_hint, Some(true));
    assert_eq!(hint("depot_setup_verify").idempotent_hint, Some(true));
    assert_eq!(hint("depot_setup_apply").idempotent_hint, Some(true));
}

#[test]
fn a_call_while_the_capability_is_off_changes_nothing() {
    let backend = Arc::new(Backend::default());
    let (server, _h) = server(false, backend.clone());
    for tool in SETUP_TOOLS {
        let answer = call(&server, tool, json!({ "hosts": [{ "name": "a" }] }));
        let refused = answer.is_err() || answer.unwrap().is_error == Some(true);
        assert!(refused, "{tool}");
    }
    assert!(backend.calls.lock().unwrap().is_empty());
}

#[test]
fn plan_probes_the_listed_hosts_hands_the_reports_to_the_backend_and_applies_nothing() {
    let backend = Arc::new(Backend::default());
    let (server, _h) = server(true, backend.clone());
    let r = call(
        &server,
        "depot_setup_plan",
        json!({ "hosts": [{ "name": "a" }, { "name": "b", "ssh": "rom@b" }] }),
    )
    .unwrap();
    assert_ne!(r.is_error, Some(true), "{r:?}");
    assert_eq!(r.structured_content.unwrap()["hosts_seen"], 2);
    assert_eq!(*backend.calls.lock().unwrap(), ["plan 2"]);
}

#[test]
fn apply_and_verify_reach_the_backend() {
    let backend = Arc::new(Backend::default());
    let (server, _h) = server(true, backend.clone());
    let applied = call(
        &server,
        "depot_setup_apply",
        json!({ "hosts": [{ "name": "a" }] }),
    )
    .unwrap();
    assert_eq!(
        applied.structured_content.unwrap()["done"][0],
        "bootstrap:a"
    );
    let verified = call(&server, "depot_setup_verify", json!({})).unwrap();
    assert_eq!(verified.structured_content.unwrap()["rows"][0]["ran"], true);
    assert_eq!(*backend.calls.lock().unwrap(), ["apply 1", "verify"]);
}

#[test]
fn a_bad_host_list_is_refused_before_any_host_is_asked_or_anything_is_planned() {
    let backend = Arc::new(Backend::default());
    let (server, _h) = server(true, backend.clone());
    for args in [
        json!({}),
        json!({ "hosts": [] }),
        json!({ "hosts": [{ "name": "a", "ssh": "-oProxyCommand=x" }] }),
        json!({ "hosts": [{ "name": "a" }], "extra": 1 }),
    ] {
        let e = call(&server, "depot_setup_plan", args.clone()).expect_err(&args.to_string());
        assert_eq!(e.code.0, -32602);
    }
    assert!(backend.calls.lock().unwrap().is_empty());
}
