mod common;

use std::time::Instant;

use busfactory_core::Redactor;
use rmcp::ServerHandler;
use serde_json::json;

#[test]
fn a_server_started_without_depot_tells_a_depot_call_how_to_get_the_tools() {
    let (plain, _home) = common::server(common::caps(), Redactor::new());
    let reply = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap()
        .block_on(plain.call_async(
            None,
            None,
            "depot_workers",
            json!({}).as_object().cloned(),
            Instant::now(),
        ))
        .expect("a refusal the client can read");
    assert_eq!(reply.is_error, Some(true));
    let text = reply.content[0].as_text().unwrap().text.clone();
    assert!(text.contains("busfactory mcp --depot"), "{text}");
    assert!(text.contains("DEPOT_COORDINATOR_URL"), "{text}");
}

#[test]
fn the_instructions_of_a_server_without_depot_name_the_flag() {
    let (plain, _home) = common::server(common::caps(), Redactor::new());
    let text = plain.get_info().instructions.unwrap();
    assert!(text.contains("busfactory mcp --depot"), "{text}");
}
