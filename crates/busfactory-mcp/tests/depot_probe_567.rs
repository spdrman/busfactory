mod common;

use std::collections::BTreeMap;
use std::net::TcpListener;
use std::path::Path;
use std::sync::Arc;
use std::time::Instant;

use async_trait::async_trait;
use busfactory_core::Redactor;
use busfactory_depot_core::client::DepotClient;
use busfactory_depot_core::config::DepotConfig;
use busfactory_depot_core::fake_client::FakeClient;
use busfactory_depot_core::luggage::LuggageManifest;
use busfactory_depot_core::probe::{HostShell, HostSpec, INFO_COMMAND};
use busfactory_mcp::{Depot, Server, SshShell};
use rmcp::model::CallToolResult;
use rmcp::ErrorData;
use serde_json::{json, Value};

struct Fake {
    answers: BTreeMap<String, Result<String, String>>,
    asked: std::sync::Mutex<Vec<String>>,
}

#[async_trait]
impl HostShell for Fake {
    async fn run(&self, host: &HostSpec, command: &str) -> Result<String, String> {
        assert_eq!(command, INFO_COMMAND);
        self.asked.lock().unwrap().push(host.name.clone());
        self.answers.get(&host.name).cloned().unwrap()
    }

    async fn tcp_open(&self, _address: &str, _port: u16) -> bool {
        true
    }
}

fn info(arch: &str) -> String {
    json!({
        "Architecture": arch, "NCPU": 4, "MemTotal": 8_000_000_000u64, "ServerVersion": "29.0.2",
        "Name": "n", "OperatingSystem": "Ubuntu", "SecurityOptions": ["name=rootless"],
        "Swarm": { "LocalNodeState": "inactive", "ControlAvailable": false },
    })
    .to_string()
}

fn server(shell: Option<Arc<Fake>>) -> (Server, busfactory_testkit::Xdg) {
    let (server, home) = common::server(common::caps(), Redactor::new());
    let fleet = Arc::new(FakeClient::default());
    let staging = fleet.clone();
    let mut server = server.with_depot(Depot {
        client: fleet,
        config: DepotConfig::default(),
        stage: Box::new(move |_root| {
            let fleet = staging.clone();
            Box::pin(async move {
                fleet
                    .stage(&LuggageManifest::new(Vec::new()), Path::new("unused"))
                    .await
                    .map(|s| s.digest)
            })
        }),
    });
    if let Some(shell) = shell {
        server = server.with_host_shell(shell);
    }
    (server, home)
}

fn call(server: &Server, args: Value) -> Result<CallToolResult, ErrorData> {
    tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap()
        .block_on(server.call_async(
            None,
            None,
            "depot_probe_hosts",
            args.as_object().cloned(),
            Instant::now(),
        ))
}

fn fake(answers: &[(&str, Result<String, String>)]) -> Arc<Fake> {
    Arc::new(Fake {
        answers: answers
            .iter()
            .map(|(n, a)| ((*n).to_owned(), a.clone()))
            .collect(),
        asked: Default::default(),
    })
}

#[test]
fn the_tool_is_listed_read_only_only_when_hosts_can_be_probed() {
    let (without, _h) = server(None);
    assert!(!without
        .tools()
        .iter()
        .any(|t| t.name == "depot_probe_hosts"));
    let (with, _h) = server(Some(fake(&[])));
    let tools = with.tools();
    let tool = tools
        .iter()
        .find(|t| t.name == "depot_probe_hosts")
        .expect("listed");
    assert_eq!(tool.input_schema["additionalProperties"], false);
    assert_eq!(
        tool.annotations.as_ref().unwrap().read_only_hint,
        Some(true)
    );
    assert_eq!(
        tool.annotations.as_ref().unwrap().destructive_hint,
        Some(false)
    );
}

#[test]
fn every_host_is_reported_in_the_order_given_and_a_dead_one_does_not_hide_the_others() {
    let shell = fake(&[
        ("a", Ok(info("x86_64"))),
        ("b", Err("ssh: Connection refused".into())),
        ("c", Ok(info("aarch64"))),
    ]);
    let (server, _h) = server(Some(shell.clone()));
    let r = call(
        &server,
        json!({"hosts": [{"name": "a", "ssh": "rom@a"}, {"name": "b", "ssh": "rom@b"}, {"name": "c", "ssh": "rom@c"}]}),
    )
    .unwrap();
    assert_ne!(r.is_error, Some(true), "{r:?}");
    let body = r.structured_content.unwrap();
    let hosts = body["hosts"].as_array().unwrap();
    let names: Vec<&str> = hosts.iter().map(|h| h["name"].as_str().unwrap()).collect();
    assert_eq!(names, ["a", "b", "c"]);
    assert_eq!(hosts[0]["arch"], "amd64");
    assert_eq!(hosts[0]["daemon"], "rootless");
    assert_eq!(hosts[1]["reachable"], false);
    assert!(hosts[1]["problem"]
        .as_str()
        .unwrap()
        .contains("Connection refused"));
    assert_eq!(hosts[2]["arch"], "arm64");
    assert_eq!(shell.asked.lock().unwrap().len(), 3);
}

#[test]
fn a_bad_host_list_is_refused_before_any_host_is_asked() {
    let shell = fake(&[("a", Ok(info("x86_64")))]);
    let (server, _h) = server(Some(shell.clone()));
    for args in [
        json!({}),
        json!({"hosts": []}),
        json!({"hosts": [{"name": "a", "ssh": "-oProxyCommand=x"}]}),
        json!({"hosts": [{"name": "a"}, {"name": "a"}]}),
        json!({"hosts": [{"name": "a", "port": 22}]}),
        json!({"hosts": [{"name": "a"}], "extra": 1}),
        json!({"hosts": (0..33).map(|i| json!({"name": format!("h{i}")})).collect::<Vec<_>>()}),
    ] {
        let e = call(&server, args.clone()).expect_err(&args.to_string());
        assert_eq!(e.code.0, -32602, "{args}");
    }
    assert!(shell.asked.lock().unwrap().is_empty());
}

#[test]
fn the_local_shell_runs_a_command_and_reports_a_failure_with_its_text() {
    let shell = SshShell::default();
    let here = HostSpec {
        name: "here".into(),
        ssh: None,
        address: None,
    };
    let rt = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap();
    assert_eq!(rt.block_on(shell.run(&here, "printf ok")).unwrap(), "ok");
    let err = rt
        .block_on(shell.run(&here, "echo boom >&2; exit 3"))
        .unwrap_err();
    assert!(err.contains("boom"), "{err}");
}

#[test]
fn the_shell_sees_an_open_port_and_a_closed_one() {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let open = listener.local_addr().unwrap().port();
    let closed = {
        let l = TcpListener::bind("127.0.0.1:0").unwrap();
        l.local_addr().unwrap().port()
    };
    let rt = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap();
    assert!(rt.block_on(SshShell::default().tcp_open("127.0.0.1", open)));
    assert!(!rt.block_on(SshShell::default().tcp_open("127.0.0.1", closed)));
}
