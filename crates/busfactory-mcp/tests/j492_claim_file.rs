//! #492 (security): the claim the session gives with the first "pending" answer is what proves a
//! process that comes back is the one that asked. `busfactory mcp` keeps it 0600 next to the token
//! file, never shows it to the driver, and sends it with the next attach or panel request.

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
}

impl SessionLink for Fake {
    fn list(&self) -> Result<Value, String> {
        Ok(json!({"sessions": [{"id": SESSION}]}))
    }
    fn target(&self) -> Result<String, String> {
        Ok(SESSION.into())
    }
    fn call(&self, _client: &str, request: Value) -> Result<Value, String> {
        if request["op"] == "capabilities" {
            return Ok(
                json!({"rev": 0, "locked": false, "accepted": false, "allowed": [], "denied": [], "own": []}),
            );
        }
        self.sent.lock().unwrap().push(request);
        Ok(json!({"status": "pending", "claim": "clm-SECRET-0123"}))
    }
}

// One test: the token file's place is an environment variable, which every test of this process
// would share.
#[test]
fn j492_the_claim_is_kept_privately_next_to_the_token_and_sent_with_the_next_ask() {
    let fake = Arc::new(Fake::default());
    let mut caps = Caps::default();
    caps.allow("attach").unwrap();
    caps.allow("present").unwrap();
    let (s, home) = common::server(caps, Redactor::new());
    let s = s.with_session(fake.clone());
    let token_file = home
        .path()
        .join("tokens")
        .join("accept")
        .join("client.token");
    std::env::set_var("BUSFACTORY_CLIENT_TOKEN_FILE", &token_file);
    let claim_file = home
        .path()
        .join("tokens")
        .join("accept")
        .join("client.token.claim");

    let shown = serde_json::to_string(
        &s.call(
            None,
            "busfactory_attach",
            json!({}).as_object().cloned(),
            Instant::now(),
        )
        .unwrap(),
    )
    .unwrap();
    assert!(
        !shown.contains("clm-SECRET-0123"),
        "the driver never sees it: {shown}"
    );
    assert!(fake.sent.lock().unwrap()[0]
        .get("claim")
        .is_none_or(Value::is_null));
    assert_eq!(
        std::fs::read_to_string(&claim_file).unwrap().trim(),
        "clm-SECRET-0123"
    );
    assert_eq!(
        std::fs::metadata(&claim_file).unwrap().permissions().mode() & 0o777,
        0o600
    );

    for (tool, args) in [
        ("busfactory_attach", json!({})),
        ("session_present", json!({"title": "t"})),
    ] {
        fake.sent.lock().unwrap().clear();
        s.call(None, tool, args.as_object().cloned(), Instant::now())
            .unwrap();
        let sent = fake.sent.lock().unwrap().clone();
        let last = sent.last().unwrap();
        assert_eq!(last["claim"], "clm-SECRET-0123", "{tool}: {sent:?}");
    }
}
