//! #544: workflow_show_in_session takes the id of an attached run, which the session (not this
//! server) holds, and hands the screen the journal to follow so the pinned panel redraws as steps move.

mod common;

use std::fs;
use std::sync::{Arc, Mutex};
use std::time::Instant;

use busfactory_core::Redactor;
use busfactory_mcp::{Caps, SessionLink};
use serde_json::{json, Value};

const SESSION: &str = "01JCABCDEF0123456789XYZABC";
const RUN: &str = "run-01A";
const JOURNAL: &str = "0b1f6c2e-7f5a-4c0e-9d57-3f3a5f4a9c11";
const POOL: &str = include_str!("../../../fixtures/workflows/attached/pool-fanout.toml");

#[derive(Default)]
struct Fake {
    sent: Mutex<Vec<Value>>,
}

impl SessionLink for Fake {
    fn list(&self) -> Result<Value, String> {
        Ok(json!({"sessions": [{"id": SESSION}]}))
    }
    fn target(&self) -> Result<String, String> {
        Ok(SESSION.into())
    }
    fn call(&self, _client: &str, request: Value) -> Result<Value, String> {
        match request["op"].as_str() {
            Some("capabilities") => Ok(
                json!({"rev": 0, "locked": false, "accepted": false, "allowed": [], "denied": [], "own": []}),
            ),
            Some("status") => Ok(json!({"attached_queue": []})),
            Some("attached_run_status") if request["run"] == RUN => Ok(json!({"runs": [
                {"run": RUN, "workflow": "pool-fanout", "state": "running", "journal": JOURNAL}
            ]})),
            Some("attached_run_status") => Err("no run".into()),
            _ => {
                self.sent.lock().unwrap().push(request);
                Ok(json!({"accepted": true}))
            }
        }
    }
}

fn server() -> (busfactory_mcp::Server, busfactory_testkit::Xdg, Arc<Fake>) {
    let link = Arc::new(Fake::default());
    let mut caps = Caps::default();
    caps.allow("present").unwrap();
    let (s, home) = common::server(caps, Redactor::new());
    let dir = home.path().join("proj/.busfactory/workflows");
    fs::create_dir_all(&dir).unwrap();
    fs::write(dir.join("pool-fanout.toml"), format!("{POOL}\n[limits]\nmax_parallel = 2\n")).unwrap();
    fs::write(dir.join("other.toml"), include_str!("../../../fixtures/workflows/graph/fan-out.toml")).unwrap();
    (s.with_session(link.clone()), home, link)
}

fn show(s: &busfactory_mcp::Server, args: Value) -> rmcp::model::CallToolResult {
    s.call(None, "workflow_show_in_session", args.as_object().cloned(), Instant::now()).unwrap()
}

#[test]
fn j544_an_attached_run_id_is_accepted_and_the_screen_is_told_which_journal_to_follow() {
    let (s, _home, link) = server();
    let r = show(&s, json!({"name": "pool-fanout", "run": RUN, "pin": true}));
    assert_ne!(r.is_error, Some(true), "{r:?}");
    let sent = link.sent.lock().unwrap().clone();
    let flow = &sent[0]["flow"];
    assert_eq!(flow["name"], "pool-fanout", "{flow}");
    assert_eq!(flow["run"], JOURNAL, "{flow}");
    assert_eq!(flow["pin"], true, "{flow}");
}

#[test]
fn j544_a_run_of_another_workflow_is_not_shown_as_this_one() {
    let (s, _home, link) = server();
    let r = show(&s, json!({"name": "other", "run": RUN}));
    assert_eq!(r.is_error, Some(true), "{r:?}");
    assert!(link.sent.lock().unwrap().is_empty());
}

#[test]
fn j544_an_id_nobody_knows_is_still_refused() {
    let (s, _home, link) = server();
    let r = show(&s, json!({"name": "pool-fanout", "run": "nope"}));
    assert_eq!(r.is_error, Some(true), "{r:?}");
    assert!(link.sent.lock().unwrap().is_empty());
}
