mod common;

use std::sync::Arc;
use std::time::Instant;

use busfactory_core::Redactor;
use busfactory_depot_core::client::DepotClient;
use busfactory_depot_core::config::{DepotConfig, PassengerSpec};
use busfactory_depot_core::fake_client::FakeClient;
use busfactory_depot_core::luggage::LuggageManifest;
use busfactory_depot_core::{PassengerState, TicketId};
use busfactory_mcp::{Depot, Server};
use serde_json::{json, Value};

struct Rig {
    server: Server,
    fleet: Arc<FakeClient>,
    _home: busfactory_testkit::Xdg,
}

fn rig() -> Rig {
    let (server, home) = common::server(common::caps(), Redactor::new());
    let fleet = Arc::new(FakeClient::default());
    let staging = fleet.clone();
    let server = server.with_depot(Depot {
        client: fleet.clone(),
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
    });
    Rig {
        server,
        fleet,
        _home: home,
    }
}

impl Rig {
    fn listed(&self) -> Vec<Value> {
        let reply = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap()
            .block_on(self.server.call_async(
                None,
                None,
                "depot_passengers",
                json!({}).as_object().cloned(),
                Instant::now(),
            ))
            .unwrap();
        reply.structured_content.unwrap()["passengers"]
            .as_array()
            .unwrap()
            .clone()
    }

    fn add(&self, key: &str, queue: Option<&str>) -> TicketId {
        let request = DepotConfig::default()
            .request(PassengerSpec {
                argv: vec!["cargo".into(), "test".into()],
                profile: Some("unit-test".into()),
                image: Some("rust".into()),
                idempotency_key: Some(key.into()),
                queue: queue.map(str::to_owned),
                ..Default::default()
            })
            .unwrap();
        tokio::runtime::Builder::new_current_thread()
            .build()
            .unwrap()
            .block_on(self.fleet.submit(&request))
            .unwrap()
            .ticket_id
    }

    fn wait_at(&self, passenger: TicketId, number: u32) {
        let reason = format!("number {number} in the queue, waiting for room on a bus");
        self.fleet
            .set_state(passenger, PassengerState::Submitted, Some(&reason))
            .unwrap();
    }
}

fn of<'a>(list: &'a [Value], passenger: TicketId) -> &'a Value {
    list.iter()
        .find(|p| p["id"].as_str().unwrap().parse::<TicketId>().unwrap() == passenger)
        .unwrap()
}

#[test]
fn the_list_reply_carries_the_queue_number_of_a_waiting_passenger_1030() {
    let r = rig();
    let first = r.add("a", None);
    let second = r.add("b", None);
    r.wait_at(first, 1);
    r.wait_at(second, 2);
    let list = r.listed();
    assert_eq!(of(&list, first)["queue_number"], 1, "{list:?}");
    assert_eq!(of(&list, second)["queue_number"], 2, "{list:?}");
}

#[test]
fn the_list_reply_keeps_the_queue_name_next_to_the_number_1030() {
    let r = rig();
    let passenger = r.add("a", Some("bench"));
    r.wait_at(passenger, 4);
    let list = r.listed();
    let entry = of(&list, passenger);
    assert_eq!(entry["queue"], "bench", "{entry}");
    assert_eq!(entry["queue_number"], 4, "{entry}");
}

#[test]
fn a_passenger_with_no_place_in_the_queue_has_no_queue_number_1030() {
    let r = rig();
    let passenger = r.add("a", None);
    let list = r.listed();
    let entry = of(&list, passenger);
    assert!(
        entry.get("queue_number").is_none_or(Value::is_null),
        "{entry}"
    );
    assert_eq!(entry["state"], "queued", "{entry}");
}
