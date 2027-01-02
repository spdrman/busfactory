mod common;

use std::sync::Arc;
use std::time::Instant;

use busfactory_core::Redactor;
use busfactory_depot_core::config::DepotConfig;
use busfactory_depot_core::fake_client::FakeClient;
use busfactory_depot_core::stats::{Load, State};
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
fn the_queue_reply_carries_load_and_the_description_says_to_read_its_state_994() {
    let (server, fleet, _home) = rig();
    fleet.set_load(Load {
        state: State::Overloaded,
        queued: 7,
        ..Load::default()
    });
    let reply = queue(&server);
    assert_eq!(reply["load"]["state"], "overloaded", "{reply}");
    let tool = server
        .tools()
        .into_iter()
        .find(|t| t.name == "depot_queue")
        .unwrap();
    let description = tool.description.unwrap().to_string();
    assert!(description.contains("load.state"), "{description}");
}

#[test]
fn an_older_coordinator_sends_no_load_in_the_queue_reply_994() {
    let (server, fleet, _home) = rig();
    fleet.set_load(Load::default());
    fleet.older_coordinator();
    assert!(queue(&server).get("load").is_none());
}
