//! #497: the stop cap of `route_create` and `route_update` is a startup setting
//! (`--max-route-stops`, default 32), and the size cap stays 64 KiB.

mod common;

use std::fs;
use std::time::Instant;

use busfactory_core::Redactor;
use busfactory_mcp::Caps;
use busfactory_testkit::Xdg;
use serde_json::{json, Value};

const STOP: &str = "[[stop]]\ndriver = \"general\"\nprompt = \"{{input}}\"\n\n";

fn setup(max: Option<usize>) -> (busfactory_mcp::Server, Xdg) {
    let mut caps = Caps::new(true, false, false, vec![]).unwrap();
    caps.max_route_stops = max;
    let (server, home) = common::server(caps, Redactor::new());
    fs::create_dir_all(home.path().join("proj/.busfactory")).unwrap();
    (server, home)
}

fn call(server: &busfactory_mcp::Server, tool: &str, args: Value) -> Value {
    let r = server
        .call(None, tool, args.as_object().cloned(), Instant::now())
        .unwrap();
    serde_json::to_value(r).unwrap()
}

fn create(server: &busfactory_mcp::Server, name: &str, toml: &str) -> Value {
    call(
        server,
        "route_create",
        json!({ "name": name, "scope": "project", "toml": toml }),
    )
}

fn text(r: &Value) -> String {
    r["content"][0]["text"]
        .as_str()
        .unwrap_or_default()
        .to_owned()
}

#[test]
fn j497_the_default_cap_is_32_and_the_refusal_names_the_flag() {
    let (server, home) = setup(None);
    let r = create(&server, "many", &STOP.repeat(33));
    assert_eq!(r["isError"], true, "{r}");
    assert!(text(&r).contains("33 stops, the most is 32"), "{r}");
    assert!(text(&r).contains("--max-route-stops"), "{r}");
    assert!(!home
        .path()
        .join("proj/.busfactory/routes/many.toml")
        .exists());
    assert_ne!(create(&server, "ok32", &STOP.repeat(32))["isError"], true);
}

#[test]
fn j497_a_raised_cap_accepts_a_wider_route_through_create() {
    let (server, home) = setup(Some(40));
    let r = create(&server, "wide", &STOP.repeat(40));
    assert_ne!(r["isError"], true, "{r}");
    assert!(home
        .path()
        .join("proj/.busfactory/routes/wide.toml")
        .is_file());
    let r = create(&server, "wider", &STOP.repeat(41));
    assert_eq!(r["isError"], true, "{r}");
    assert!(text(&r).contains("41 stops, the most is 40"), "{r}");
}

#[test]
fn j497_a_raised_cap_holds_for_route_update_too() {
    let (server, _home) = setup(Some(40));
    let made = create(&server, "grow", &STOP.repeat(2));
    let rev = made["structuredContent"]["revision"]
        .as_str()
        .unwrap()
        .to_owned();
    let args = |n: usize, rev: &str| json!({ "name": "grow", "scope": "project", "toml": STOP.repeat(n), "expected_revision": rev });
    let r = call(&server, "route_update", args(41, &rev));
    assert_eq!(r["isError"], true, "{r}");
    let r = call(&server, "route_update", args(40, &rev));
    assert_ne!(r["isError"], true, "{r}");
}

#[test]
fn j497_the_cap_can_also_be_lowered() {
    let (server, _home) = setup(Some(2));
    assert_eq!(create(&server, "three", &STOP.repeat(3))["isError"], true);
    assert_ne!(create(&server, "two", &STOP.repeat(2))["isError"], true);
}

#[test]
fn j497_the_size_cap_does_not_move_with_the_stop_cap() {
    let (server, _home) = setup(Some(500));
    let mut text_ = STOP.to_owned();
    while text_.len() <= 64 * 1024 {
        text_.push_str("# padding padding padding padding padding padding padding padding\n");
    }
    let r = create(&server, "big", &text_);
    assert_eq!(r["isError"], true, "{r}");
    assert!(text(&r).contains("65536"), "{r}");
}

#[test]
fn j497_the_tool_description_states_both_numbers() {
    let (server, _home) = setup(None);
    let tools = serde_json::to_value(server.tools()).unwrap();
    let d = tools
        .as_array()
        .unwrap()
        .iter()
        .find(|t| t["name"] == "route_create")
        .unwrap()["description"]
        .as_str()
        .unwrap()
        .to_owned();
    assert!(
        d.contains("64 KiB") && d.contains("32 stops") && d.contains("--max-route-stops"),
        "{d}"
    );
}
