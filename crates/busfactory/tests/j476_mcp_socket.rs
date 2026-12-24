//! #476 (J6) over a real socket: the real `busfactory mcp` binary asks a session's control endpoint
//! for the capabilities. The endpoint is the shipped one and the stand-in behind it keeps the same
//! `Policy` the terminal session keeps (and refuses a client whose token it did not give), so what
//! is under test is the wire: no live session or no accept means no `capability_allow`, an accepted
//! client changes its own set, the lock refuses, and a change at the keyboard reaches the client's
//! `tools/list` without it asking for anything.
#![cfg(unix)]

mod common;

use std::path::Path;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use busfactory_control::{private_dir, runtime_dir, Endpoint};
use busfactory_core::mcp_caps::Policy;
use busfactory_core::remote::{Ask, Remote};
use busfactory_core::Redactor;
use busfactory_testkit::xdg_temp;
use common::mcp_client::{mcp_command, McpClient, Protocol};
use serde_json::json;
use tokio::sync::mpsc;

const TOKEN: &str = "tok-j476-real-socket";

type Keyboard = Arc<Mutex<Policy>>;

fn short_run() -> tempfile::TempDir {
    tempfile::Builder::new()
        .prefix("ab")
        .tempdir_in("/tmp")
        .unwrap()
}

/// A live session in `run`'s runtime directory, answered by a stand-in loop that holds the policy.
fn session(handle: &tokio::runtime::Handle, run: &Path, policy: Keyboard) -> Endpoint {
    let dir = runtime_dir(Some(run.as_os_str()), run, run);
    private_dir(&dir).unwrap();
    let info = json!({"id": "01JCJ476000000000000000000", "cwd": "~/app", "lead": "lead", "model": "sonnet", "started": "2026-11-14T10:00:00Z"});
    let mut ep = Endpoint::open(&dir, "01JCJ476000000000000000000", &info).unwrap();
    let (tx, mut rx) = mpsc::channel::<Remote>(16);
    handle.spawn(async move {
        while let Some(event) = rx.recv().await {
            if let Remote::Call { client, ask, reply } = event {
                let mut p = policy.lock().unwrap();
                let answer = match ask {
                    Ask::Capabilities { token, base, tools, depot } => {
                        p.report(&base, &tools, depot);
                        Ok(p.view(&client, token.as_deref() == Some(TOKEN)))
                    }
                    Ask::Capability { token, capability, on } if token == TOKEN => p.change(&client, &capability, on),
                    Ask::Capability { .. } => Err("this client is not accepted: ask the user to accept it at the busfactory keyboard".to_owned()),
                    _ => Ok(json!({})),
                };
                let _ = reply.send(answer);
            }
        }
    });
    let _in = handle.enter();
    ep.serve(tx, Redactor::new()).unwrap();
    ep
}

fn client(home: &Path, run: &Path, token_file: Option<&Path>) -> McpClient {
    let mut cmd = mcp_command(home, &["--confirm", "never"]);
    cmd.env("XDG_RUNTIME_DIR", run);
    if let Some(f) = token_file {
        cmd.env("BUSFACTORY_CLIENT_TOKEN_FILE", f);
    }
    McpClient::spawn(cmd, Protocol::V2026_07_28, home)
}

fn names(c: &mut McpClient) -> Vec<String> {
    c.list_tools()
        .iter()
        .map(|t| t["name"].as_str().unwrap().to_owned())
        .collect()
}

/// `tools/list` until `tool` is (or is not) in it, for as long as a tick and a bit.
fn listed_soon(c: &mut McpClient, tool: &str, want: bool) -> bool {
    for _ in 0..40 {
        if names(c).iter().any(|n| n == tool) == want {
            return true;
        }
        std::thread::sleep(Duration::from_millis(250));
    }
    false
}

fn runtime() -> (tokio::runtime::Handle, tokio::sync::oneshot::Sender<()>) {
    let rt = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap();
    let handle = rt.handle().clone();
    let (stop, stopped) = tokio::sync::oneshot::channel::<()>();
    std::thread::spawn(move || {
        rt.block_on(async {
            let _ = stopped.await;
        })
    });
    (handle, stop)
}

#[test]
fn j476_without_a_live_session_or_an_accept_there_is_no_capability_allow() {
    let home = xdg_temp();
    let run = short_run();
    // No session at all.
    let mut c = client(home.path(), run.path(), None);
    let listed = names(&mut c);
    assert!(listed.iter().any(|n| n == "capability_list"), "{listed:?}");
    assert!(
        !listed
            .iter()
            .any(|n| n == "capability_allow" || n == "capability_deny"),
        "{listed:?}"
    );
    assert_eq!(
        c.call("capability_allow", json!({"capability": "run"}))
            .unwrap_err()
            .code,
        -32602
    );
    drop(c);
    // A session that has accepted nobody: this client has no token file.
    let (handle, _stop) = runtime();
    let policy: Keyboard = Arc::default();
    let _ep = session(&handle, run.path(), policy.clone());
    let none = home.path().join("no-such-token");
    let mut c = client(home.path(), run.path(), Some(&none));
    assert!(!names(&mut c).iter().any(|n| n == "capability_allow"));
    assert_eq!(
        c.call("capability_allow", json!({"capability": "run"}))
            .unwrap_err()
            .code,
        -32602
    );
    let listed = c.call("capability_list", json!({})).unwrap();
    assert_eq!(listed["structuredContent"]["accepted"], false, "{listed}");
}

#[test]
fn j476_a_no_flag_server_does_not_take_the_controller_slot() {
    use busfactory_mcp::SessionLink;
    let home = xdg_temp();
    let run = short_run();
    let (handle, _stop) = runtime();
    let _ep = session(&handle, run.path(), Arc::default());
    // No flags, no accept token: it lists tools, then lives through a few of the one-second ticks.
    let none = home.path().join("no-such-token");
    let mut c = client(home.path(), run.path(), Some(&none));
    assert!(names(&mut c).iter().any(|n| n == "capability_list"));
    std::thread::sleep(Duration::from_millis(2500));
    assert!(names(&mut c).iter().any(|n| n == "capability_list"));
    // The real controller still gets the one slot.
    let dir = runtime_dir(Some(run.path().as_os_str()), run.path(), run.path());
    let second = busfactory_control::Link::new(dir, None);
    let got = second.call("controller", json!({"op": "capabilities", "client_token": TOKEN, "base": [], "tools": [], "depot": false}));
    assert!(
        got.is_ok(),
        "a second client could not take control: {got:?}"
    );
}

#[test]
fn j476_an_accepted_client_changes_its_own_set_and_the_keyboard_reaches_its_tools_list() {
    let home = xdg_temp();
    let run = short_run();
    let (handle, _stop) = runtime();
    let policy: Keyboard = Arc::default();
    let _ep = session(&handle, run.path(), policy.clone());
    let token = home.path().join("client.token");
    std::fs::write(&token, TOKEN).unwrap();
    let mut c = client(home.path(), run.path(), Some(&token));
    let listed = names(&mut c);
    assert!(
        listed.iter().any(|n| n == "capability_allow")
            && listed.iter().any(|n| n == "capability_deny"),
        "{listed:?}"
    );
    assert!(!listed.iter().any(|n| n == "workflow_run"));
    let r = c
        .call("capability_allow", json!({"capability": "run"}))
        .unwrap();
    assert_ne!(r["isError"], true, "{r}");
    assert!(
        names(&mut c).iter().any(|n| n == "workflow_run"),
        "listed without reconnecting"
    );
    // The session's own state moved, not only the cache.
    assert!(policy.lock().unwrap().view("x", true)["rev"].as_u64() > Some(0));
    // The keyboard locks: the client is refused, and the session is the one saying so.
    policy.lock().unwrap().lock(true);
    let r = c
        .call("capability_deny", json!({"capability": "run"}))
        .unwrap();
    assert_eq!(r["isError"], true, "{r}");
    assert!(r.to_string().contains("locked"), "{r}");
    policy.lock().unwrap().lock(false);
    // A keyboard change shows up in tools/list on its own (the short tick or the next call).
    policy
        .lock()
        .unwrap()
        .keyboard(true, "write", None)
        .unwrap();
    assert!(
        listed_soon(&mut c, "workflow_create", true),
        "the keyboard's allow reaches the client"
    );
    policy
        .lock()
        .unwrap()
        .keyboard(false, "write", None)
        .unwrap();
    assert!(
        listed_soon(&mut c, "workflow_create", false),
        "the keyboard's deny reaches the client"
    );
}
