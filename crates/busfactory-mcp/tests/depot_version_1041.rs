mod common;

use std::sync::Arc;
use std::time::Instant;

use busfactory_core::Redactor;
use busfactory_depot_core::api::{version_line, CLIENT_VERSION};
use busfactory_depot_core::config::DepotConfig;
use busfactory_depot_core::fake_client::FakeClient;
use busfactory_mcp::{Depot, Server};
use serde_json::{json, Value};

fn rig() -> (Server, Arc<FakeClient>, busfactory_testkit::Xdg) {
    let (server, home) = common::server(common::caps(), Redactor::new());
    let fleet = Arc::new(FakeClient::default());
    let server = server.with_depot(Depot {
        client: fleet.clone(),
        config: DepotConfig::default(),
        stage: Box::new(|_root| Box::pin(async { Ok(String::new()) })),
    });
    (server, fleet, home)
}

fn queue(server: &Server) -> Value {
    tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap()
        .block_on(server.call_async(
            None,
            None,
            "depot_queue",
            json!({}).as_object().cloned(),
            Instant::now(),
        ))
        .unwrap()
        .structured_content
        .unwrap()
}

#[test]
fn the_queue_reply_carries_both_versions_and_says_when_they_differ_1041() {
    let (server, fleet, _home) = rig();
    fleet.set_coordinator_version("0.0.1-rc9");
    let reply = queue(&server);
    assert_eq!(reply["coordinator_version"], "0.0.1-rc9", "{reply}");
    assert_eq!(reply["client_version"], CLIENT_VERSION, "{reply}");
    assert_eq!(
        reply["versions"],
        version_line("0.0.1-rc9", CLIENT_VERSION),
        "{reply}"
    );
}

#[test]
fn an_older_coordinator_sends_no_version_and_the_reply_has_no_versions_line_1041() {
    let (server, fleet, _home) = rig();
    fleet.older_coordinator();
    let reply = queue(&server);
    assert!(reply.get("coordinator_version").is_none(), "{reply}");
    assert!(reply.get("versions").is_none(), "{reply}");
}
