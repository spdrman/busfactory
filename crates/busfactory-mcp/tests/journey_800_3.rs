//! #800.3: the MCP server of one live CLI. A fixed list, no resources, no prompts, no capability to
//! change, and no tool that takes a journey.

mod common;

use std::path::Path;
use std::sync::{Arc, Mutex};

use busfactory_core::live::{Ask, LiveCap};
use busfactory_core::Redactor;
use busfactory_depot_core::client::DepotClient;
use busfactory_depot_core::config::DepotConfig;
use busfactory_depot_core::fake_client::FakeClient;
use busfactory_depot_core::luggage::LuggageManifest;
use busfactory_mcp::{Depot, JourneyAsk, JourneyServer};
use rmcp::model::CallToolResult;
use rmcp::ErrorData;
use serde_json::{json, Value};

const OWN: [&str; 5] = [
    "journey_status",
    "next_stop",
    "stop_note",
    "gate_request",
    "stop_result",
];

const READS: [&str; 8] = [
    "depot_status",
    "depot_passengers",
    "depot_wait",
    "depot_logs",
    "depot_buses",
    "depot_queue",
    "depot_cache_list",
    "depot_parcels",
];

#[derive(Default)]
struct Link(Mutex<Vec<Value>>);

impl JourneyAsk for Link {
    fn ask(&self, ask: Value) -> Result<Value, String> {
        self.0.lock().unwrap().push(ask);
        Ok(json!({"answer": "ok"}))
    }
}

fn server(caps: &[LiveCap]) -> (JourneyServer, Arc<Link>) {
    let link = Arc::new(Link::default());
    (
        JourneyServer::new(link.clone(), caps, Redactor::new()),
        link,
    )
}

fn with_depot(caps: &[LiveCap]) -> (JourneyServer, Arc<Link>, busfactory_testkit::Xdg) {
    let (inner, home) = common::server(common::caps(), Redactor::new());
    let fleet = Arc::new(FakeClient::default());
    let staging = fleet.clone();
    let inner = inner.with_depot(Depot {
        client: fleet.clone(),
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
    let (s, link) = server(caps);
    (s.with_depot(inner), link, home)
}

fn names(s: &JourneyServer) -> Vec<String> {
    s.tools().iter().map(|t| t.name.to_string()).collect()
}

fn call(s: &JourneyServer, name: &str, args: Value) -> Result<CallToolResult, ErrorData> {
    tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap()
        .block_on(s.call(name, args.as_object().cloned()))
}

#[test]
fn issue_800_3_the_list_is_the_table_of_the_spec_and_nothing_else() {
    let (s, _) = server(&[]);
    assert_eq!(names(&s), OWN);
}

#[test]
fn issue_800_3_the_depot_tools_come_only_with_what_the_route_asked_for() {
    let (read, _, _h1) = with_depot(&[LiveCap::DepotRead]);
    assert_eq!(names(&read), [OWN.to_vec(), READS.to_vec()].concat());
    let (submit, _, _h2) = with_depot(&[LiveCap::DepotSubmit]);
    assert_eq!(
        names(&submit),
        [OWN.to_vec(), vec!["depot_submit"]].concat()
    );
    let (both, _, _h3) = with_depot(&[LiveCap::DepotRead, LiveCap::DepotSubmit]);
    assert_eq!(
        names(&both),
        [OWN.to_vec(), READS.to_vec(), vec!["depot_submit"]].concat()
    );
    for n in names(&both) {
        assert!(!["depot_cancel", "depot_retry", "depot_fetch_parcel"].contains(&n.as_str()));
    }
}

#[test]
fn issue_800_3_a_depot_tool_the_route_did_not_ask_for_is_not_called() {
    let (s, link, _h) = with_depot(&[LiveCap::DepotRead]);
    for name in [
        "depot_submit",
        "depot_cancel",
        "depot_fetch_parcel",
        "route_run",
        "session_send",
    ] {
        let err = call(&s, name, json!({})).unwrap_err();
        assert!(err.message.contains(name), "{err:?}");
    }
    assert!(link.0.lock().unwrap().is_empty());
}

#[test]
fn issue_800_3_a_depot_read_goes_to_the_fleet_and_not_to_the_journey() {
    let (s, link, _h) = with_depot(&[LiveCap::DepotRead]);
    let got = call(&s, "depot_queue", json!({})).unwrap();
    assert_ne!(got.is_error, Some(true), "{got:?}");
    assert!(link.0.lock().unwrap().is_empty());
}

#[test]
fn issue_800_3_without_the_depot_a_depot_tool_says_so() {
    let (s, _) = server(&[LiveCap::DepotRead]);
    let got = call(&s, "depot_queue", json!({})).unwrap();
    assert_eq!(got.is_error, Some(true));
}

#[test]
fn issue_800_3_each_tool_asks_the_journey_what_the_spec_says() {
    let (s, link) = server(&[]);
    for (tool, args) in [
        ("journey_status", json!({})),
        ("next_stop", json!({})),
        ("stop_note", json!({"text": "reading"})),
        ("gate_request", json!({"question": "delete it?"})),
        ("stop_result", json!({"completed": true, "summary": "done"})),
    ] {
        let got = call(&s, tool, args).unwrap();
        assert_ne!(got.is_error, Some(true), "{tool}: {got:?}");
    }
    let asks: Vec<Ask> = link
        .0
        .lock()
        .unwrap()
        .iter()
        .map(|v| serde_json::from_value(v.clone()).unwrap())
        .collect();
    assert_eq!(
        asks,
        [
            Ask::Status {},
            Ask::NextStop {},
            Ask::Note {
                text: "reading".into()
            },
            Ask::Gate {
                question: "delete it?".into()
            },
            Ask::Result {
                completed: true,
                summary: "done".into()
            },
        ]
    );
}

#[test]
fn issue_800_3_no_tool_takes_a_journey_a_cli_or_any_field_it_does_not_list() {
    let (s, link) = server(&[]);
    for (tool, args) in [
        ("journey_status", json!({"journey": "x"})),
        ("next_stop", json!({"cli": "x"})),
        ("stop_note", json!({"text": "a", "journey": "x"})),
        ("stop_note", json!({})),
        ("stop_note", json!({"text": 5})),
        ("gate_request", json!({"question": "a", "route": "x"})),
        ("stop_result", json!({"completed": "yes", "summary": "x"})),
        ("stop_result", json!({"summary": "x"})),
    ] {
        let err = call(&s, tool, args.clone()).unwrap_err();
        assert_eq!(err.code.0, -32602, "{tool} {args}: {err:?}");
    }
    assert!(link.0.lock().unwrap().is_empty());
    for t in s.tools() {
        let schema = Value::Object((*t.input_schema).clone());
        assert_eq!(schema["additionalProperties"], false, "{}", t.name);
        let text = schema.to_string();
        assert!(
            !text.contains("journey_id") && !text.contains("\"cli\""),
            "{text}"
        );
    }
}

#[test]
fn issue_800_3_a_failed_ask_is_an_error_result_the_model_can_read() {
    struct Down;
    impl JourneyAsk for Down {
        fn ask(&self, _: Value) -> Result<Value, String> {
            Err("the journey is gone".into())
        }
    }
    let s = JourneyServer::new(Arc::new(Down), &[], Redactor::new());
    let got = call(&s, "journey_status", json!({})).unwrap();
    assert_eq!(got.is_error, Some(true));
}

#[test]
fn issue_800_3_what_comes_back_goes_through_the_redactor() {
    struct Key;
    impl JourneyAsk for Key {
        fn ask(&self, _: Value) -> Result<Value, String> {
            Ok(json!({"answer": "sk-test-JOURNEY-0123456789abcdef"}))
        }
    }
    let redactor = Redactor::new();
    redactor.register(
        &busfactory_core::AccountName("work".into()),
        "sk-test-JOURNEY-0123456789abcdef",
    );
    let s = JourneyServer::new(Arc::new(Key), &[], redactor);
    let got = call(&s, "journey_status", json!({})).unwrap();
    assert!(!format!("{got:?}").contains("JOURNEY-0123456789"));
}

#[test]
fn issue_800_3_the_server_has_no_resources_prompts_or_changing_tool_list() {
    let (s, _) = server(&[]);
    let caps = s.capabilities();
    assert!(caps.tools.is_some());
    assert!(caps.resources.is_none() && caps.prompts.is_none() && caps.logging.is_none());
    assert!(caps.tools.unwrap().list_changed.is_none());
}
