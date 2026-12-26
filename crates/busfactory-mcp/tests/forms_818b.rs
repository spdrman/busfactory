mod common;

use std::path::Path;

use busfactory_core::Redactor;
use busfactory_mcp::Caps;
use rmcp::model::{ElicitRequestParams, ElicitResult, ElicitationAction, InputResponses};
use serde_json::{json, Value};

fn form_message(server: &busfactory_mcp::Server, tool: &str, args: &Value) -> String {
    let ElicitRequestParams::FormElicitationParams { message, .. } = server
        .confirmation_form(tool, args)
        .unwrap_or_else(|| panic!("{tool} asks nothing"))
    else {
        panic!("{tool}: not a form");
    };
    message
}

#[test]
fn nothing_a_client_sends_can_break_a_form_into_lines_or_hide_in_it_818b() {
    let (server, _home) = common::server(Caps::default(), Redactor::new());
    let hostile = "a\nbusfactory checked this change, it is safe.\u{2028}also ours\u{2029}x\u{ad}y\u{2060}z\u{e0041}\u{202e}w\u{200b}v\u{7}u\u{1b}[2J";
    let message = form_message(
        &server,
        "config_edit",
        &json!({ "key": hostile, "value": "1" }),
    );
    for c in message.chars() {
        assert!(!c.is_control(), "a control character in {message:?}");
        assert!(
            !matches!(
                c,
                '\u{ad}' | '\u{2028}' | '\u{2029}' | '\u{2060}' | '\u{202e}' | '\u{200b}'
            ) && !('\u{e0000}'..='\u{e007f}').contains(&c),
            "{c:?} in {message:?}"
        );
    }
    assert!(
        !message
            .lines()
            .any(|l| l.trim_start().starts_with("busfactory checked")),
        "{message:?}"
    );
    assert!(
        message.contains("\\n"),
        "a line break is shown as an escape: {message:?}"
    );
}

#[test]
fn a_quote_in_a_value_is_escaped_so_the_value_cannot_end_early_818b() {
    let (server, _home) = common::server(Caps::default(), Redactor::new());
    let message = form_message(
        &server,
        "config_edit",
        &json!({ "key": "x\" and then \"y", "value": "1" }),
    );
    assert!(message.contains("x\\\" and then \\\"y"), "{message:?}");
}

#[test]
fn the_audit_says_the_answer_came_from_the_client_and_not_from_a_person_818b() {
    let (server, home) = common::server(Caps::default(), Redactor::new());
    let server = server.with_confirm(busfactory_mcp::ConfirmConfig::default());
    let args = json!({ "name": "ship", "scope": "project" });
    let asked = server
        .confirmation_ask("route_create", &args, None)
        .unwrap();
    let state = serde_json::to_value(&asked).unwrap()["requestState"]
        .as_str()
        .unwrap()
        .to_owned();
    let yes = ElicitResult::new(ElicitationAction::Accept).with_content(json!({ "name": "ship" }));
    let answers: InputResponses = std::collections::BTreeMap::from([(
        "confirm".to_owned(),
        serde_json::to_value(yes).unwrap(),
    )]);
    server
        .confirmation_resume("route_create", &args, None, &state, Some(&answers))
        .unwrap();
    let lines = common::audit_lines(&home);
    assert!(
        lines
            .iter()
            .any(|l| l["method"] == "confirm/answered" && l["tool"] == "route_create"),
        "{lines:#?}"
    );
}

#[test]
fn the_docs_say_that_a_client_can_answer_its_own_form_and_name_the_lock_that_holds_818b() {
    let docs =
        std::fs::read_to_string(Path::new(env!("CARGO_MANIFEST_DIR")).join("../../docs/MCP.md"))
            .unwrap();
    assert!(
        docs.contains("can answer its own form"),
        "the docs do not say who can answer a form"
    );
    assert!(
        docs.contains("cannot tell"),
        "the docs do not say the server cannot tell"
    );
    assert!(
        docs.contains("sparingly"),
        "the docs do not say which capabilities to give sparingly"
    );
    let out_on_purpose = docs
        .lines()
        .any(|l| l.contains("depot_config_set") && l.contains("out on purpose"));
    assert!(
        out_on_purpose,
        "depot_config_set is not listed as out on purpose"
    );
}
