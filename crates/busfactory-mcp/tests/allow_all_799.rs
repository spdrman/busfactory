mod common;

use std::sync::{Arc, Mutex, Once};

use busfactory_core::mcp_caps::ALL;
use busfactory_core::Redactor;
use busfactory_mcp::{Caps, Server, SessionLink};
use serde_json::{json, Value};

const TOKEN: &str = "tok-799";

struct Said(Mutex<Value>);

impl SessionLink for Said {
    fn list(&self) -> Result<Value, String> {
        Ok(json!({"sessions": []}))
    }
    fn target(&self) -> Result<String, String> {
        Ok("01JCABCDEF0123456789XYZABC".into())
    }
    fn call(&self, _: &str, request: Value) -> Result<Value, String> {
        match request["op"].as_str() {
            Some("capabilities") => Ok(self.0.lock().unwrap().clone()),
            _ => Ok(json!({"accepted": true})),
        }
    }
}

fn token_file() {
    static ONCE: Once = Once::new();
    ONCE.call_once(|| {
        let file = std::env::temp_dir().join(format!("allow-all-799-token-{}", std::process::id()));
        std::fs::write(&file, TOKEN).unwrap();
        std::env::set_var("BUSFACTORY_CLIENT_TOKEN_FILE", file);
    });
}

fn listed(view: Value) -> Vec<String> {
    token_file();
    let (server, _home): (Server, _) = common::server(Caps::default(), Redactor::new());
    let server = server.with_session(Arc::new(Said(Mutex::new(view))));
    server
        .tools_for("claude-code")
        .iter()
        .map(|t| t.name.to_string())
        .collect()
}

fn view(all: bool, allowed: &[&str], denied: &[&str]) -> Value {
    json!({ "rev": 1, "locked": false, "accepted": true, "allowed": allowed, "denied": denied, "own": [], "all": all })
}

#[test]
fn a_session_that_says_all_lists_every_tool_of_every_capability_this_server_knows() {
    let with_all = listed(view(true, &[], &[]));
    let with_every_name = listed(view(false, &ALL, &[]));
    assert_eq!(with_all, with_every_name);
    for tool in [
        "route_create",
        "route_run",
        "session_list",
        "tool_add",
        "route_pack",
        "attached_route_run",
    ] {
        assert!(
            with_all.contains(&tool.to_owned()),
            "{tool} in {with_all:?}"
        );
    }
}

#[test]
fn all_with_one_capability_denied_leaves_that_one_off() {
    let tools = listed(view(true, &[], &["run"]));
    assert!(tools.contains(&"route_create".to_owned()));
    assert!(!tools.contains(&"route_run".to_owned()), "{tools:?}");
}

#[test]
fn a_session_that_does_not_say_all_changes_nothing() {
    let tools = listed(
        json!({ "rev": 1, "locked": false, "accepted": true, "allowed": [], "denied": [], "own": [] }),
    );
    assert!(!tools.contains(&"route_create".to_owned()), "{tools:?}");
    assert!(!tools.contains(&"route_run".to_owned()), "{tools:?}");
}
