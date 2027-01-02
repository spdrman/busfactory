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
    let config: DepotConfig = serde_json::from_value(json!({
        "queues": {
            "default": {"priority": 50},
            "bench": {"buses": ["w1"], "lend_to": ["default"]},
        }
    }))
    .unwrap();
    let fleet = Arc::new(FakeClient::new(config.clone()));
    let bus: busfactory_depot_core::BusInfo = serde_json::from_value(json!({
        "id": "w1", "hostname": "w1", "platform": {"arch": "arm64"}, "eligible": true,
        "availability": "ready",
        "total": {"nano_cpus": 8_000_000_000u64, "memory_bytes": 16u64 << 30},
        "observed_at_ms": 1,
        "queues": [{"queue": "bench", "standing": "member"}, {"queue": "default", "standing": "lent", "lent_by": "bench"}],
        "lent_to": ["default"],
    }))
    .unwrap();
    fleet.set_buses(vec![bus]);
    let server = server.with_depot(Depot {
        client: fleet.clone(),
        config,
        stage: Box::new(|_root| Box::pin(async { Ok(String::new()) })),
    });
    (server, fleet, home)
}

fn call(server: &Server, tool: &str) -> Value {
    tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap()
        .block_on(server.call_async(
            None,
            None,
            tool,
            json!({}).as_object().cloned(),
            Instant::now(),
        ))
        .unwrap()
        .structured_content
        .unwrap()
}

#[test]
fn the_queue_tool_carries_one_block_per_queue_with_bus_standing_and_state_972() {
    let (server, fleet, _home) = rig();
    let mut load = Load::default();
    load.queues.insert(
        "bench".into(),
        Load {
            state: State::Held,
            ..Load::default()
        },
    );
    fleet.set_load(load);
    let reply = call(&server, "depot_queue");
    let names: Vec<&str> = reply["queues"]
        .as_array()
        .unwrap()
        .iter()
        .map(|b| b["name"].as_str().unwrap())
        .collect();
    assert!(
        names.contains(&"default") && names.contains(&"bench"),
        "{reply}"
    );
    let rows = reply["queues"][0]["buses"].as_array().unwrap();
    assert!(rows.iter().all(|r| r["standing"].is_string()), "{reply}");
    assert_eq!(reply["load"]["queues"]["bench"]["state"], "held", "{reply}");
}

#[test]
fn the_buses_tool_carries_the_queues_and_lent_to_of_each_bus_972() {
    let (server, _fleet, _home) = rig();
    let reply = call(&server, "depot_buses");
    let bus = &reply["buses"][0];
    assert_eq!(bus["queues"][0]["queue"], "bench", "{reply}");
    assert_eq!(bus["queues"][1]["standing"], "lent", "{reply}");
    assert_eq!(bus["queues"][1]["lent_by"], "bench", "{reply}");
    assert_eq!(bus["lent_to"][0], "default", "{reply}");
}

#[test]
fn an_older_coordinator_reply_without_queues_still_reads_972() {
    let (server, fleet, _home) = rig();
    fleet.older_coordinator();
    let reply = call(&server, "depot_queue");
    assert!(reply.get("queued").is_some(), "{reply}");
}
