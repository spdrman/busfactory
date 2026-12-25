//! #474 (J5): a client that was accepted before is known again by a token the stdio process keeps
//! in a private file (BUSFACTORY_CLIENT_TOKEN_FILE overrides where). It goes down as a resume
//! before an attach or a panel request, a token the session hands back is stored there, and it is
//! never shown to the driver.

mod common;

use std::os::unix::fs::PermissionsExt;
use std::sync::{Arc, Mutex};
use std::time::Instant;

use busfactory_core::Redactor;
use busfactory_mcp::{Caps, SessionLink};
use serde_json::{json, Value};

const SESSION: &str = "01JCABCDEF0123456789XYZABC";

#[derive(Default)]
struct Fake {
    sent: Mutex<Vec<Value>>,
    hand_back: Mutex<Option<String>>,
}

impl SessionLink for Fake {
    fn list(&self) -> Result<Value, String> {
        Ok(json!({"sessions": [{"id": SESSION}]}))
    }
    fn target(&self) -> Result<String, String> {
        Ok(SESSION.into())
    }
    fn call(&self, _client: &str, request: Value) -> Result<Value, String> {
        // The capability sync of every call (#476) is not what these tests are about.
        if request["op"] == "capabilities" {
            return Ok(
                json!({"rev": 0, "locked": false, "accepted": false, "allowed": [], "denied": [], "own": []}),
            );
        }
        self.sent.lock().unwrap().push(request);
        Ok(match self.hand_back.lock().unwrap().clone() {
            Some(t) => json!({"status": "attached", "client_token": t}),
            None => json!({"status": "pending"}),
        })
    }
}

fn server() -> (busfactory_mcp::Server, busfactory_testkit::Xdg, Arc<Fake>) {
    let fake = Arc::new(Fake::default());
    let mut caps = Caps::default();
    caps.allow("attach").unwrap();
    caps.allow("present").unwrap();
    let (s, home) = common::server(caps, Redactor::new());
    (s.with_session(fake.clone()), home, fake)
}

fn ops(fake: &Fake) -> Vec<String> {
    let sent = std::mem::take(&mut *fake.sent.lock().unwrap());
    sent.iter()
        .map(|r| r["op"].as_str().unwrap().to_owned())
        .collect()
}

fn go(s: &busfactory_mcp::Server, tool: &str) -> String {
    let args = if tool == "session_present" {
        json!({"title": "t"})
    } else {
        json!({})
    };
    let out = s
        .call(None, tool, args.as_object().cloned(), Instant::now())
        .unwrap();
    serde_json::to_string(&out).unwrap()
}

// One test: the token file's place is an environment variable, which every test of this
// process would share.
#[test]
fn j474_the_stored_token_goes_down_as_a_resume_and_a_handed_back_one_is_stored_privately() {
    let (s, home, fake) = server();
    let file = home
        .path()
        .join("tokens")
        .join("accept")
        .join("client.token");
    std::env::set_var("BUSFACTORY_CLIENT_TOKEN_FILE", &file);

    // No file yet: nothing to resume with.
    go(&s, "busfactory_attach");
    assert_eq!(ops(&fake), ["attach"]);

    // The session hands a token back: it is stored 0600 in a 0700 directory, and never shown.
    *fake.hand_back.lock().unwrap() = Some("cl-SECRET-0123".into());
    let shown = go(&s, "busfactory_attach");
    assert!(
        !shown.contains("cl-SECRET-0123"),
        "the token is never shown: {shown}"
    );
    assert_eq!(
        std::fs::read_to_string(&file).unwrap().trim(),
        "cl-SECRET-0123"
    );
    assert_eq!(
        std::fs::metadata(&file).unwrap().permissions().mode() & 0o777,
        0o600
    );
    assert_eq!(
        std::fs::metadata(file.parent().unwrap())
            .unwrap()
            .permissions()
            .mode()
            & 0o777,
        0o700
    );
    ops(&fake);

    // A later process reads it and says it first, for the attach and for the panel.
    *fake.hand_back.lock().unwrap() = None;
    for tool in ["busfactory_attach", "session_present"] {
        go(&s, tool);
        let sent = std::mem::take(&mut *fake.sent.lock().unwrap());
        assert_eq!(sent[0]["op"], "resume", "{tool}: {sent:?}");
        assert_eq!(sent[0]["client_token"], "cl-SECRET-0123");
        assert_eq!(sent.len(), 2, "{tool}: {sent:?}");
    }
}

#[test]
fn j474_the_tools_take_no_token_argument() {
    let (s, _home, _fake) = server();
    for t in s
        .tools()
        .iter()
        .filter(|t| ["busfactory_attach", "session_present"].contains(&&*t.name))
    {
        let props = serde_json::to_value(&*t.input_schema).unwrap()["properties"].clone();
        assert!(
            props.get("client_token").is_none(),
            "a driver never handles it: {}",
            t.name
        );
    }
}
