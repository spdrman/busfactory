//! #477 (J7): the tool and extension tools behind `--allow tools`. Each call is shown with the real
//! registry of a session behind a stand-in link, and the extension tools with a real registry and
//! store in a throwaway home.

mod common;

use std::sync::{Arc, Mutex, Once};
use std::time::Instant;

use busfactory_core::live_tools::LiveTools;
use busfactory_core::mcp_caps::Policy;
use busfactory_core::Redactor;
use busfactory_extension::registry::Registry;
use busfactory_mcp::{Caps, SessionLink};
use rmcp::model::{Implementation, JsonObject};
use serde_json::{json, Value};

const TOOL_TOOLS: [&str; 3] = ["tool_add", "tool_list", "tool_remove"];
const EXT_TOOLS: [&str; 5] = [
    "extension_search",
    "extension_install",
    "extension_verify",
    "extension_update",
    "extension_remove",
];

/// The terminal session as this process sees it: `tool` requests go to a real registry, and the
/// capabilities (what the keyboard allowed, the lock, what a client switched on) are the session's own
/// policy, as the control socket serves them. A client that shows the token is accepted.
struct Session {
    live: LiveTools,
    policy: Mutex<Policy>,
}

const TOKEN: &str = "tok-j477";

impl SessionLink for Session {
    fn list(&self) -> Result<Value, String> {
        Ok(json!({"sessions": []}))
    }
    fn target(&self) -> Result<String, String> {
        Ok("01JCABCDEF0123456789XYZABC".into())
    }
    fn call(&self, client: &str, request: Value) -> Result<Value, String> {
        let accepted = request["client_token"].as_str() == Some(TOKEN);
        let strings = |v: &Value| {
            v.as_array().map_or_else(Vec::new, |a| {
                a.iter()
                    .filter_map(|s| s.as_str().map(str::to_owned))
                    .collect::<Vec<_>>()
            })
        };
        match request["op"].as_str() {
            Some("tool") => self.live.apply(&request, Some(client)),
            Some("capabilities") => {
                let mut policy = self.policy.lock().unwrap();
                policy.report(
                    &strings(&request["base"]),
                    &strings(&request["tools"]),
                    request["devq"] == true,
                );
                Ok(policy.view(client, accepted))
            }
            Some("capability") if accepted => self.policy.lock().unwrap().change(
                client,
                request["capability"].as_str().unwrap_or(""),
                request["on"] == true,
            ),
            Some("capability") => Err(
                "this client is not accepted: ask the user to accept it at the busfactory keyboard"
                    .into(),
            ),
            _ => Ok(json!({"accepted": true})),
        }
    }
}

/// Every test's clients show the same token, from the file the client side reads.
fn token_file() {
    static ONCE: Once = Once::new();
    ONCE.call_once(|| {
        let file = std::env::temp_dir().join(format!("j477-client-token-{}", std::process::id()));
        std::fs::write(&file, TOKEN).unwrap();
        std::env::set_var("BUSFACTORY_CLIENT_TOKEN_FILE", file);
    });
}

fn server(
    on: bool,
) -> (
    busfactory_mcp::Server,
    busfactory_testkit::Xdg,
    Arc<Session>,
) {
    token_file();
    let sess = Arc::new(Session {
        live: LiveTools::default(),
        policy: Mutex::default(),
    });
    let mut caps = Caps::default();
    if on {
        caps.allow("tools").unwrap();
    }
    let (s, home) = common::server(caps, Redactor::new());
    (s.with_session(sess.clone()), home, sess)
}

fn call(
    s: &busfactory_mcp::Server,
    name: &str,
    args: Value,
) -> Result<rmcp::model::CallToolResult, rmcp::ErrorData> {
    let client = Implementation::new("claude-code", "1");
    s.call(
        Some(&client),
        name,
        args.as_object().cloned(),
        Instant::now(),
    )
}

fn ok(s: &busfactory_mcp::Server, name: &str, args: Value) -> Value {
    let r = call(s, name, args).unwrap();
    assert_ne!(r.is_error, Some(true), "{name}: {r:?}");
    r.structured_content.expect("structured content")
}

fn text(r: &rmcp::model::CallToolResult) -> String {
    serde_json::to_string(&r.content).unwrap()
}

#[test]
fn j477_the_tool_and_extension_tools_are_listed_only_with_allow_tools() {
    let names = |s: &busfactory_mcp::Server| {
        s.tools()
            .iter()
            .map(|t| t.name.to_string())
            .collect::<Vec<_>>()
    };
    let (off, ..) = server(false);
    let (on, ..) = server(true);
    for t in TOOL_TOOLS.iter().chain(&EXT_TOOLS) {
        assert!(
            !names(&off).contains(&t.to_string()),
            "{t} listed with tools off"
        );
        assert!(
            names(&on).contains(&t.to_string()),
            "{t} missing with tools on"
        );
    }
    // A client cannot approve what it added: there is no tool for that.
    assert!(
        !names(&on)
            .iter()
            .any(|n| (n.starts_with("tool_") || n.starts_with("extension_"))
                && (n.contains("allow") || n.contains("approve"))),
        "{:?}",
        names(&on)
    );
}

#[test]
fn j477_a_client_can_add_list_and_remove_a_tool() {
    let (s, _home, sess) = server(true);
    ok(
        &s,
        "tool_add",
        json!({"pattern": "tea", "description": "gitea cli", "agents": ["explore"]}),
    );
    let t = &sess.live.list()[0];
    assert_eq!(t.pattern.to_string(), "bash(tea *)");
    assert_eq!(
        (t.description.as_str(), t.agents.clone()),
        ("gitea cli", vec!["explore".to_owned()])
    );
    // Tagged with the client that did it.
    assert_eq!(t.via.as_deref(), Some("claude-code"));
    let listed = ok(&s, "tool_list", json!({}));
    assert_eq!(listed["tools"][0]["pattern"], "bash(tea *)");
    assert_eq!(listed["tools"][0]["approved"], false);
    ok(&s, "tool_remove", json!({"pattern": "bash(tea *)"}));
    assert!(sess.live.list().is_empty());
}

#[test]
fn j477_a_tool_added_over_mcp_cannot_run_unattended() {
    let (s, _home, sess) = server(true);
    ok(&s, "tool_add", json!({"pattern": "tea"}));
    assert!(
        !sess.live.list()[0].approved,
        "it starts at ask until the keyboard allows it"
    );
    let r = call(&s, "tool_add", json!({"pattern": "bash(sudo *)"})).unwrap();
    assert_eq!(r.is_error, Some(true));
    let r = call(&s, "tool_add", json!({"pattern": "tea", "approved": true}));
    assert!(r.is_err(), "no argument can approve it");
}

#[test]
fn j477_with_tools_off_every_call_is_refused_and_names_the_command_that_enables_it() {
    let (s, _home, sess) = server(false);
    for name in TOOL_TOOLS.iter().chain(&EXT_TOOLS) {
        let e = call(&s, name, json!({})).expect_err(name);
        assert_eq!(e.code.0, -32602, "{name}");
        assert!(
            e.message.contains("/mcp allow tools"),
            "{name}: {}",
            e.message
        );
    }
    assert!(sess.live.list().is_empty());
}

#[test]
fn j477_a_client_cannot_switch_tools_on_for_itself_and_the_keyboard_can() {
    let (s, _home, sess) = server(false);
    let r = call(&s, "capability_allow", json!({"capability": "tools"})).unwrap();
    assert_eq!(r.is_error, Some(true));
    assert!(text(&r).contains("/mcp allow tools"), "{}", text(&r));
    assert!(call(&s, "tool_add", json!({"pattern": "tea"})).is_err());
    // The keyboard switches it on, the tools show up for the client, and they work.
    let said = sess
        .policy
        .lock()
        .unwrap()
        .keyboard(true, "tools", None)
        .unwrap();
    assert!(said.contains("tools"), "{said}");
    assert!(s
        .tools_for("claude-code")
        .iter()
        .any(|t| t.name == "tool_add"));
    ok(&s, "tool_add", json!({"pattern": "tea"}));
    assert_eq!(sess.live.list().len(), 1);
}

#[test]
fn j477_with_the_session_locked_the_tools_stay_as_the_keyboard_left_them() {
    let (s, _home, sess) = server(false);
    sess.policy.lock().unwrap().lock(true);
    let r = call(&s, "capability_allow", json!({"capability": "tools"})).unwrap();
    assert_eq!(r.is_error, Some(true));
    assert!(
        text(&r).contains("locked") && text(&r).contains("/mcp unlock"),
        "{}",
        text(&r)
    );
    let e = call(&s, "tool_add", json!({"pattern": "tea"})).expect_err("refused");
    assert!(e.message.contains("/mcp allow tools"), "{}", e.message);
    sess.policy.lock().unwrap().lock(false);
    sess.policy
        .lock()
        .unwrap()
        .keyboard(true, "tools", None)
        .unwrap();
    ok(&s, "tool_add", json!({"pattern": "tea"}));
}

#[test]
fn j477_a_call_is_audited_with_the_client_that_made_it() {
    let (s, home, _sess) = server(true);
    ok(&s, "tool_add", json!({"pattern": "tea"}));
    let lines = common::audit_lines(&home);
    let line = lines
        .iter()
        .find(|l| l["tool"] == "tool_add")
        .expect("an audit line");
    assert_eq!(line["client"]["name"], "claude-code");
    assert_eq!(line["via"], "mcp");
}

/// A package in a registry under the home, at `version`.
fn publish(home: &busfactory_testkit::Xdg, version: &str) -> String {
    let id = "org.thirdparty.busfactory.mycli";
    let template =
        std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../examples/extensions/template");
    let dir = home.path().join(format!("src-{version}"));
    copy_tree(&template, &dir);
    let m = dir.join("busfactory-extension.toml");
    let body = std::fs::read_to_string(&m)
        .unwrap()
        .replace("org.example.busfactory.examplecli", id)
        .replacen(
            "version = \"0.1.0\"",
            &format!("version = \"{version}\""),
            1,
        );
    std::fs::write(&m, body).unwrap();
    Registry::publish(&home.paths.config.join("extension-registry"), &dir).unwrap();
    id.to_owned()
}

fn copy_tree(from: &std::path::Path, to: &std::path::Path) {
    std::fs::create_dir_all(to).unwrap();
    for e in std::fs::read_dir(from).unwrap().flatten() {
        let (src, dst) = (e.path(), to.join(e.file_name()));
        if src.is_dir() {
            copy_tree(&src, &dst);
        } else {
            std::fs::copy(&src, &dst).unwrap();
        }
    }
}

#[test]
fn j477_a_client_can_search_install_verify_update_and_remove_an_extension() {
    let (s, home, _sess) = server(true);
    let id = publish(&home, "0.1.0");
    let found = ok(&s, "extension_search", json!({"query": "mycli"}));
    assert_eq!(found["extensions"][0]["id"], id);

    let installed = ok(&s, "extension_install", json!({"spec": id}));
    assert_eq!(installed["id"], id);
    // Verified before it is enabled, and left off until the keyboard enables it.
    assert_eq!(installed["verified"], true);
    assert_eq!(installed["enabled"], false);
    assert!(installed["enable_with"]
        .as_str()
        .unwrap()
        .contains("busfactory extensions enable"));
    let state = busfactory_extension::store::Store::open(&home.paths.data.join("extensions"))
        .state()
        .unwrap();
    assert!(state.extensions[&id].disabled);

    let verified = ok(&s, "extension_verify", json!({"id": id}));
    assert_eq!(verified["ok"], true);

    publish(&home, "0.2.0");
    let updated = ok(&s, "extension_update", json!({"id": id}));
    assert_eq!(updated["version"], "0.2.0");

    ok(&s, "extension_remove", json!({"id": id}));
    let state = busfactory_extension::store::Store::open(&home.paths.data.join("extensions"))
        .state()
        .unwrap();
    assert!(!state.extensions.contains_key(&id));
}

#[test]
fn j477_an_extension_install_takes_no_secret_and_keeps_the_cli_checks() {
    let (s, home, _sess) = server(true);
    let id = publish(&home, "0.1.0");
    for extra in ["token", "key", "password", "secret", "accept"] {
        let mut args = json!({"spec": id});
        args[extra] = json!("sk-test-0123456789abcdef");
        let e = call(&s, "extension_install", args).expect_err(extra);
        assert_eq!(e.code.0, -32602, "{extra}");
    }
    // A package the registry does not have is the CLI's refusal, not a crash.
    let r = call(
        &s,
        "extension_install",
        json!({"spec": "org.nobody.nothing"}),
    )
    .unwrap();
    assert_eq!(r.is_error, Some(true));
    // So is a bad version.
    let r = call(
        &s,
        "extension_install",
        json!({"spec": format!("{id}@latest")}),
    )
    .unwrap();
    assert_eq!(r.is_error, Some(true));
}

/// Every key in `value` is one `schema` declares, all the way down.
fn undeclared(schema: &Value, value: &Value, at: &str, out: &mut Vec<String>) {
    match value {
        Value::Object(m) => {
            let props = schema.get("properties").and_then(Value::as_object);
            for (k, v) in m {
                match props.and_then(|p| p.get(k)) {
                    Some(s) => undeclared(s, v, &format!("{at}.{k}"), out),
                    None => out.push(format!("{at}.{k}")),
                }
            }
        }
        Value::Array(a) => a
            .iter()
            .for_each(|v| undeclared(&schema["items"], v, at, out)),
        _ => {}
    }
}

#[test]
fn j490_every_output_schema_closes_and_declares_what_the_tool_returns() {
    let (s, home, _sess) = server(true);
    let id = publish(&home, "0.1.0");
    let listed: Vec<Value> = s
        .tools()
        .iter()
        .filter(|t| TOOL_TOOLS.iter().chain(&EXT_TOOLS).any(|n| t.name == *n))
        .map(|t| serde_json::to_value(t).unwrap())
        .collect();
    assert_eq!(listed.len(), 8);
    for t in &listed {
        assert_eq!(
            t["outputSchema"]["additionalProperties"], false,
            "{}",
            t["name"]
        );
        assert!(
            t["outputSchema"]["properties"].is_object(),
            "{} declares nothing",
            t["name"]
        );
    }
    publish(&home, "0.2.0");
    let calls = [
        ("tool_add", json!({"pattern": "tea"})),
        ("tool_list", json!({})),
        ("tool_remove", json!({"pattern": "bash(tea *)"})),
        ("extension_search", json!({"query": "mycli"})),
        ("extension_install", json!({"spec": format!("{id}@0.1.0")})),
        ("extension_verify", json!({"id": id})),
        ("extension_update", json!({"id": id})),
        ("extension_remove", json!({"id": id})),
    ];
    for (name, args) in calls {
        let got = ok(&s, name, args);
        let schema = &listed.iter().find(|t| t["name"] == name).unwrap()["outputSchema"];
        let mut out = Vec::new();
        undeclared(schema, &got, "", &mut out);
        assert!(
            out.is_empty(),
            "{name} returns {got} but does not declare {out:?}"
        );
    }
}

#[allow(dead_code)]
fn unused(_: JsonObject) {}
