#![allow(dead_code, unused_imports)]
#![cfg(unix)]

mod common;

use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::Arc;

use busfactory_depot::auth::Tokens;
use busfactory_depot::backup;
use busfactory_depot::coordinator::Coordinator;
use busfactory_depot::server;
use busfactory_depot_core::clock::FakeClock;
use busfactory_depot_core::config::DepotConfig;
use busfactory_depot_core::fake::FakeBackend;
use busfactory_testkit::xdg_temp;
use common::mcp_client::{lines_that_are_not_json_rpc, mcp_command, McpClient, Protocol};
use serde_json::{json, Value};

const OPERATOR: &str = "ops-token-0123456789";
const PLAIN: &str = "alice-token-0123456789";
const NOW_MS: u64 = 1_000_000;

struct Fleet {
    dir: PathBuf,
    address: String,
    state: PathBuf,
    backups: PathBuf,
    work: PathBuf,
    _runtime: tokio::runtime::Runtime,
    _coordinator: Arc<Coordinator>,
    backend: Arc<FakeBackend>,
}

fn write_token(dir: &Path, name: &str, token: &str) -> PathBuf {
    let path = dir.join(name);
    std::fs::write(&path, token).unwrap();
    path
}

fn fleet(dir: &Path) -> Fleet {
    let clock = Arc::new(FakeClock::at(NOW_MS));
    let backend = Arc::new(FakeBackend::new(clock.clone()));
    backend.add_bus_info(busfactory_depot_core::bus::BusInfo {
        id: "n1".into(),
        hostname: "docker-desktop".into(),
        platform: Default::default(),
        eligible: true,
        ineligible_reasons: Vec::new(),
        availability: busfactory_depot_core::bus::Availability::Ready,
        total: Default::default(),
        reserved: None,
        observed_at_ms: NOW_MS,
        host: Some("mars".into()),
        availability_reason: None,
        disk: None,
        labels: Vec::new(),
        exclusive: Vec::new(),
        hardware: None,
        engine: None,
        declared: None,
        gpus: Default::default(),
        guard: None,
        held_back: None,
        hosts_coordinator: false,
        disk_note: None,
        disk_cache_bytes: None,
        load: None,
    });
    let tokens = dir.join("tokens.json");
    std::fs::write(
        &tokens,
        format!(
            r#"{{"tokens":[{{"principal":"ops","token":"{OPERATOR}","operator":true}},{{"principal":"alice","token":"{PLAIN}"}}]}}"#
        ),
    )
    .unwrap();
    std::fs::set_permissions(&tokens, std::fs::Permissions::from_mode(0o600)).unwrap();
    let tokens = Tokens::load(&tokens).unwrap();
    let runtime = tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .build()
        .unwrap();
    let listener = runtime
        .block_on(tokio::net::TcpListener::bind("127.0.0.1:0"))
        .unwrap();
    let address = listener.local_addr().unwrap().to_string();
    let state = dir.join("state");
    let mut config = DepotConfig::default();
    config.server.state_dir = state.clone();
    config.server.bus_url = Some(format!("http://{address}"));
    let coordinator = Coordinator::open(config, None, backend.clone(), clock).unwrap();
    let served = dir.join("served.toml");
    std::fs::write(
        &served,
        format!("[server]\nstate_dir = {state:?}\nbus_url = \"http://{address}\"\n"),
    )
    .unwrap();
    coordinator.set_config_path(Some(served));
    runtime.spawn(server::serve(
        coordinator.clone(),
        tokens,
        listener,
        std::future::pending(),
    ));
    let running = coordinator.clone();
    runtime.spawn(async move { running.run().await });

    let backups = dir.join("backups");
    backup::take(
        &state,
        &state,
        &backups.join(backup::dir_name(NOW_MS)),
        "local",
        NOW_MS,
    )
    .unwrap();

    let work = dir.join("work");
    std::fs::create_dir_all(&work).unwrap();
    assert!(Command::new("git")
        .arg("-C")
        .arg(&work)
        .args(["init", "-q"])
        .status()
        .unwrap()
        .success());
    Fleet {
        dir: dir.to_path_buf(),
        address,
        state,
        backups,
        work,
        _runtime: runtime,
        _coordinator: coordinator,
        backend,
    }
}

impl Fleet {
    fn config(&self, name: &str, token: &str, state: &Path) -> PathBuf {
        let token = write_token(&self.dir, &format!("{name}.token"), token);
        let path = self.dir.join(format!("{name}.toml"));
        std::fs::write(
            &path,
            format!(
                "[client]\nurl = \"http://{}\"\ntoken_file = {token:?}\n[server]\nstate_dir = {state:?}\n[server.backup]\nto = {:?}\nevery = \"15m\"\n",
                self.address, self.backups
            ),
        )
        .unwrap();
        path
    }

    fn operator(&self) -> PathBuf {
        self.config("operator", OPERATOR, &self.state)
    }

    fn the_backup(&self) -> PathBuf {
        backup::latest(&self.backups).unwrap()
    }

    fn mcp(&self, config: &Path, path: Option<&str>) -> McpClient {
        self.mcp_with(config, path, &["--confirm", "never"])
    }

    fn mcp_with(&self, config: &Path, path: Option<&str>, more: &[&str]) -> McpClient {
        let mut flags = vec![
            "--depot",
            "--config",
            config.to_str().unwrap(),
            "--allow",
            "depot-control",
        ];
        flags.extend(more);
        let mut cmd = mcp_command(&self.dir, &flags);
        cmd.env_remove("DEPOT_CONFIG").current_dir(&self.work);
        if let Some(path) = path {
            cmd.env("PATH", path);
        }
        McpClient::spawn(cmd, Protocol::V2026_07_28, &self.dir)
    }

    fn cli(&self, config: &Path, path: Option<&str>, args: &[&str]) -> (i32, Value) {
        let mut cmd = common::command(&self.dir);
        cmd.args(["depot", "--config"])
            .arg(config)
            .arg("--json")
            .args(args);
        if let Some(path) = path {
            cmd.env("PATH", path);
        }
        let out = cmd.output().unwrap();
        let text = String::from_utf8_lossy(&out.stdout).into_owned();
        let body = serde_json::from_str(&text).unwrap_or_else(|_| {
            panic!(
                "depot {args:?} printed no JSON: {text:?} {}",
                String::from_utf8_lossy(&out.stderr)
            )
        });
        (out.status.code().unwrap(), body)
    }
}

fn answer(client: &mut McpClient, tool: &str, args: Value) -> Value {
    let reply = client
        .call(tool, args)
        .unwrap_or_else(|e| panic!("{tool}: {e:?}"));
    assert_ne!(reply["isError"], true, "{tool}: {reply}");
    reply["structuredContent"].clone()
}

fn refusal(client: &mut McpClient, tool: &str, args: Value) -> Value {
    let reply = client
        .call(tool, args)
        .unwrap_or_else(|e| panic!("{tool}: {e:?}"));
    assert_eq!(reply["isError"], true, "{tool}: {reply}");
    serde_json::from_str(reply["content"][0]["text"].as_str().unwrap()).unwrap()
}

fn blocked(client: &mut McpClient, tool: &str, args: Value) -> String {
    let reply = client
        .call(tool, args)
        .unwrap_or_else(|e| panic!("{tool}: {e:?}"));
    assert_eq!(reply["isError"], true, "{tool}: {reply}");
    reply["content"][0]["text"].as_str().unwrap().to_owned()
}

fn script(dir: &Path, name: &str, body: &str) -> PathBuf {
    let path = dir.join(name);
    std::fs::write(&path, format!("#!/bin/sh\n{body}\n")).unwrap();
    std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o755)).unwrap();
    path
}

fn without_time(mut report: Value) -> Value {
    report["observed_at_ms"] = json!(0);
    report
}

const INFO: &str = r#"case "$1" in info) echo '{"Architecture":"x86_64","NCPU":16,"MemTotal":34359738368}';; ps) ;; *) exit 1;; esac"#;
fn inventory_of(docker: &str) -> String {
    format!("[hosts.big]\nclass = \"pc\"\nprivileged_lab = true\ndocker = {docker}\n")
}

fn asked(c: &mut McpClient, tool: &str, args: &Value) -> (String, Value) {
    c.capabilities = json!({ "elicitation": { "form": {} } });
    let first = c.call(tool, args.clone()).unwrap();
    assert_eq!(first["resultType"], "input_required", "{first}");
    (first["requestState"].as_str().unwrap().to_owned(), first)
}

fn accepted(c: &mut McpClient, tool: &str, args: &Value, state: &str) -> Value {
    c.request(
        "tools/call",
        json!({
            "name": tool, "arguments": args, "requestState": state,
            "inputResponses": { "confirm": { "action": "accept", "content": { "name": tool } } },
        }),
    )
    .unwrap()
}

fn fake_docker(f: &Fleet, body: &str) -> (String, PathBuf) {
    let bin = f.dir.join("bin");
    std::fs::create_dir_all(&bin).unwrap();
    script(&bin, "docker", body);
    (format!("{}:/usr/bin:/bin", bin.display()), bin)
}
const ID: &str = "org.thirdparty.busfactory.mycli";

fn package(dst: &Path) -> PathBuf {
    let src = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../examples/extensions/template");
    fn copy(from: &Path, to: &Path) {
        std::fs::create_dir_all(to).unwrap();
        for e in std::fs::read_dir(from).unwrap().flatten() {
            let (a, b) = (e.path(), to.join(e.file_name()));
            if a.is_dir() {
                copy(&a, &b);
            } else {
                std::fs::copy(&a, &b).unwrap();
            }
        }
    }
    copy(&src, dst);
    let m = dst.join("busfactory-extension.toml");
    let body = std::fs::read_to_string(&m)
        .unwrap()
        .replace("org.example.busfactory.examplecli", ID);
    std::fs::write(&m, body).unwrap();
    dst.to_owned()
}

const EL: &str = r#"{"elicitation":{"form":{}}}"#;
fn msg(v: &Value) -> String {
    v["inputRequests"]["confirm"]["params"]["message"]
        .as_str()
        .unwrap_or("NO FORM")
        .to_owned()
}
fn short(v: &Value) -> String {
    let s = v.to_string();
    s.chars().take(700).collect()
}
fn client(f: &Fleet, config: &Path, path: Option<&str>, p: Protocol, allow: &str) -> McpClient {
    let mut cmd = mcp_command(
        &f.dir,
        &[
            "--depot",
            "--config",
            config.to_str().unwrap(),
            "--allow",
            allow,
        ],
    );
    cmd.env_remove("DEPOT_CONFIG").current_dir(&f.work);
    if let Some(x) = path {
        cmd.env("PATH", x);
    }
    let mut c = McpClient::spawn(cmd, p, &f.dir);
    c.capabilities = serde_json::from_str(EL).unwrap();
    if p == Protocol::V2025_11_25 {
        c.initialize_legacy().unwrap();
    }
    c
}
fn yes_as(c: &mut McpClient, p: Protocol, tool: &str, args: &Value, name: &str) -> (String, Value) {
    if p == Protocol::V2025_11_25 {
        let n = name.to_owned();
        c.answer_elicitation = Some(Box::new(
            move |_| json!({"action":"accept","content":{"name":n}}),
        ));
        let r = c
            .call(tool, args.clone())
            .unwrap_or_else(|e| json!(e.message));
        (
            c.elicitations
                .last()
                .map(|e| e["message"].to_string())
                .unwrap_or("NO FORM".into()),
            r,
        )
    } else {
        let first = c.call(tool, args.clone()).unwrap();
        let r = c.request("tools/call", json!({"name":tool,"arguments":args,"requestState":first["requestState"],"inputResponses":{"confirm":{"action":"accept","content":{"name":name}}}})).unwrap_or_else(|e| json!(e.message));
        (msg(&first), r)
    }
}
fn accept_as(c: &mut McpClient, tool: &str, args: &Value, state: &str, name: &str) -> Value {
    c.request("tools/call", json!({"name":tool,"arguments":args,"requestState":state,"inputResponses":{"confirm":{"action":"accept","content":{"name":name}}}})).unwrap_or_else(|e| json!(e.message))
}
type Policy = Arc<std::sync::Mutex<busfactory_core::mcp_caps::Policy>>;
fn keyboard_session(
    handle: &tokio::runtime::Handle,
    run: &Path,
    policy: Policy,
) -> busfactory_control::Endpoint {
    use busfactory_core::remote::{Ask, Remote};
    let dir = busfactory_control::runtime_dir(Some(run.as_os_str()), run, run);
    busfactory_control::private_dir(&dir).unwrap();
    let info = json!({"id":"01JCJ476000000000000000000","cwd":"~/app","lead":"lead","model":"sonnet","started":"2026-11-14T10:00:00Z"});
    let mut ep =
        busfactory_control::Endpoint::open(&dir, "01JCJ476000000000000000000", &info).unwrap();
    let (tx, mut rx) = tokio::sync::mpsc::channel::<Remote>(16);
    handle.spawn(async move {
        while let Some(event) = rx.recv().await {
            if let Remote::Call { client, ask, reply } = event {
                let mut p = policy.lock().unwrap();
                let answer = match ask {
                    Ask::Capabilities {
                        token,
                        base,
                        tools,
                        depot,
                    } => {
                        p.report(&base, &tools, depot);
                        Ok(p.view(&client, token.as_deref() == Some("tok")))
                    }
                    _ => Ok(json!({})),
                };
                let _ = reply.send(answer);
            }
        }
    });
    let _in = handle.enter();
    ep.serve(tx, busfactory_core::Redactor::new()).unwrap();
    ep
}

fn reply_of(c: &mut McpClient, tool: &str, args: &Value) -> Value {
    c.call(tool, args.clone())
        .unwrap_or_else(|e| json!({ "isError": true, "content": [{ "text": e.message }] }))
}

fn restarts(log: &Path) -> usize {
    std::fs::read_to_string(log)
        .unwrap_or_default()
        .matches("restart")
        .count()
}

fn is_a_refusal(reply: &Value) -> bool {
    reply["isError"] == true
}

fn is_a_change_refusal(reply: &Value) -> bool {
    let said = reply.to_string();
    is_a_refusal(reply) && said.contains("changed") && !said.contains("typed in the confirmation")
}

#[test]
fn a_capability_switched_on_at_the_keyboard_never_lets_the_first_call_run_unasked_818d() {
    for p in Protocol::BOTH {
        for can_be_asked in [true, false] {
            for warm in [false, true] {
                let home = xdg_temp();
                let f = fleet(home.path());
                let config = f.operator();
                let run = tempfile::Builder::new()
                    .prefix("ab")
                    .tempdir_in("/tmp")
                    .unwrap();
                let rt = tokio::runtime::Builder::new_multi_thread()
                    .worker_threads(1)
                    .enable_all()
                    .build()
                    .unwrap();
                let policy: Policy = Arc::default();
                let _ep = keyboard_session(rt.handle(), run.path(), policy.clone());
                let token = home.path().join("client.token");
                std::fs::write(&token, "tok").unwrap();
                let log = f.dir.join("docker.log");
                let (path, _) = fake_docker(
                    &f,
                    &format!("echo \"$@\" >> {log:?}; [ \"$1\" = inspect ] && echo true; exit 0"),
                );
                let mut cmd =
                    mcp_command(&f.dir, &["--depot", "--config", config.to_str().unwrap()]);
                cmd.env_remove("DEPOT_CONFIG")
                    .env("XDG_RUNTIME_DIR", run.path())
                    .env("BUSFACTORY_CLIENT_TOKEN_FILE", &token)
                    .env("PATH", &path)
                    .current_dir(&f.work);
                let mut c = McpClient::spawn(cmd, p, &f.dir);
                if can_be_asked {
                    c.capabilities = serde_json::from_str(EL).unwrap();
                }
                if p == Protocol::V2025_11_25 {
                    c.initialize_legacy().unwrap();
                    c.answer_elicitation = Some(Box::new(|_| json!({ "action": "decline" })));
                }
                let args = json!({ "reason": "q" });
                if warm {
                    reply_of(&mut c, "depot_restart", &args);
                }
                policy
                    .lock()
                    .unwrap()
                    .keyboard(true, "depot-control", None)
                    .unwrap();
                let reply = reply_of(&mut c, "depot_restart", &args);
                let what = format!("{p:?} can_be_asked={can_be_asked} warm={warm}: {reply}");
                assert_eq!(restarts(&log), 0, "ran without a question: {what}");
                match (can_be_asked, p) {
                    (true, Protocol::V2026_07_28) => {
                        assert_eq!(reply["resultType"], "input_required", "{what}")
                    }
                    (true, _) => assert_eq!(c.elicitations.len(), 1, "{what}"),
                    (false, _) => {
                        assert!(is_a_refusal(&reply), "{what}");
                        assert!(reply.to_string().contains("person"), "{what}");
                    }
                }
            }
        }
    }
}

#[test]
fn the_state_of_the_keyboard_between_two_calls_never_turns_a_question_into_a_run_818d() {
    let home = xdg_temp();
    let f = fleet(home.path());
    let config = f.operator();
    let run = tempfile::Builder::new()
        .prefix("ab")
        .tempdir_in("/tmp")
        .unwrap();
    let rt = tokio::runtime::Builder::new_multi_thread()
        .worker_threads(1)
        .enable_all()
        .build()
        .unwrap();
    let policy: Policy = Arc::default();
    let _ep = keyboard_session(rt.handle(), run.path(), policy.clone());
    let token = home.path().join("client.token");
    std::fs::write(&token, "tok").unwrap();
    let log = f.dir.join("docker.log");
    let (path, _) = fake_docker(
        &f,
        &format!("echo \"$@\" >> {log:?}; [ \"$1\" = inspect ] && echo true; exit 0"),
    );
    let connect = |p: Protocol| {
        let mut cmd = mcp_command(&f.dir, &["--depot", "--config", config.to_str().unwrap()]);
        cmd.env_remove("DEPOT_CONFIG")
            .env("XDG_RUNTIME_DIR", run.path())
            .env("BUSFACTORY_CLIENT_TOKEN_FILE", &token)
            .env("PATH", &path)
            .current_dir(&f.work);
        let mut c = McpClient::spawn(cmd, p, &f.dir);
        c.capabilities = serde_json::from_str(EL).unwrap();
        if p == Protocol::V2025_11_25 {
            c.initialize_legacy().unwrap();
            c.answer_elicitation = Some(Box::new(|_| json!({ "action": "decline" })));
        }
        c
    };
    let args = json!({ "reason": "walk" });
    for p in Protocol::BOTH {
        let mut c = connect(p);
        let steps: [(&str, Option<bool>); 7] = [
            ("off at the start", None),
            ("allowed", Some(true)),
            ("denied", Some(false)),
            ("allowed again", Some(true)),
            ("listed again", None),
            ("denied again", Some(false)),
            ("allowed once more", Some(true)),
        ];
        for (name, change) in steps {
            if let Some(on) = change {
                policy
                    .lock()
                    .unwrap()
                    .keyboard(on, "depot-control", None)
                    .unwrap();
            }
            if name == "listed again" {
                c.list_tools();
            }
            let on_now = matches!(
                name,
                "allowed" | "allowed again" | "listed again" | "allowed once more"
            );
            let reply = reply_of(&mut c, "depot_restart", &args);
            let what = format!("{p:?} {name}: {reply}");
            assert_eq!(restarts(&log), 0, "ran without a question: {what}");
            if on_now {
                let asked = reply["resultType"] == "input_required" || !c.elicitations.is_empty();
                assert!(asked, "{what}");
            } else {
                assert!(is_a_refusal(&reply), "{what}");
            }
            c.elicitations.clear();
        }
        drop(c);
        std::thread::sleep(std::time::Duration::from_millis(500));
        let mut fresh = connect(p);
        let reply = reply_of(&mut fresh, "depot_restart", &args);
        let what = format!("{p:?} fresh connection: {reply}");
        assert_eq!(restarts(&log), 0, "ran without a question: {what}");
        assert!(
            reply["resultType"] == "input_required" || !fresh.elicitations.is_empty(),
            "{what}"
        );
    }
}

#[test]
fn the_first_run_tool_call_after_allow_all_asks_and_does_not_run_818d() {
    for p in Protocol::BOTH {
        for warm in [false, true] {
            for wait in [0u64, 700] {
                let home = xdg_temp();
                let f = fleet(home.path());
                let config = f.operator();
                let run = tempfile::Builder::new()
                    .prefix("ab")
                    .tempdir_in("/tmp")
                    .unwrap();
                let rt = tokio::runtime::Builder::new_multi_thread()
                    .worker_threads(1)
                    .enable_all()
                    .build()
                    .unwrap();
                let policy: Policy = Arc::default();
                let _ep = keyboard_session(rt.handle(), run.path(), policy.clone());
                let token = home.path().join("client.token");
                std::fs::write(&token, "tok").unwrap();
                let mark = f.dir.join("eval-ran");
                let cases = f.work.join(".busfactory/evals/explore");
                std::fs::create_dir_all(&cases).unwrap();
                std::fs::write(
                    cases.join("one.toml"),
                    format!(
                        "prompt = \"map\"\ndone_when = \"touch {}\"\n",
                        mark.display()
                    ),
                )
                .unwrap();
                let mut cmd =
                    mcp_command(&f.dir, &["--depot", "--config", config.to_str().unwrap()]);
                cmd.env_remove("DEPOT_CONFIG")
                    .env("XDG_RUNTIME_DIR", run.path())
                    .env("BUSFACTORY_CLIENT_TOKEN_FILE", &token)
                    .current_dir(&f.work);
                let mut c = McpClient::spawn(cmd, p, &f.dir);
                c.capabilities = serde_json::from_str(EL).unwrap();
                if p == Protocol::V2025_11_25 {
                    c.initialize_legacy().unwrap();
                    c.answer_elicitation = Some(Box::new(|_| json!({ "action": "decline" })));
                }
                let args = json!({ "name": "explore" });
                if warm {
                    c.list_tools();
                    reply_of(&mut c, "driver_eval", &args);
                }
                policy.lock().unwrap().keyboard(true, "all", None).unwrap();
                std::thread::sleep(std::time::Duration::from_millis(wait));
                let reply = reply_of(&mut c, "driver_eval", &args);
                let what = format!("{p:?} warm={warm} wait={wait}: {reply}");
                assert!(
                    !mark.exists(),
                    "the done_when command ran without a question: {what}"
                );
                assert!(
                    reply["resultType"] == "input_required" || c.elicitations.len() == 1,
                    "no question was put: {what}"
                );
            }
        }
    }
}

#[test]
fn a_bus_label_that_moves_to_another_node_after_the_question_changes_nothing_818d() {
    for p in Protocol::BOTH {
        for tool in ["depot_yard_maintain", "depot_bus_check_out"] {
            let home = xdg_temp();
            let f = fleet(home.path());
            let config = f.operator();
            std::thread::sleep(std::time::Duration::from_millis(600));
            let back = f.backend.clone();
            let coordinator = f._coordinator.clone();
            let runtime = f._runtime.handle().clone();
            let relabel = move || {
                back.remove_bus("n1");
                back.add_bus_info(busfactory_depot_core::bus::BusInfo {
                    id: "n2".into(),
                    hostname: "other-host".into(),
                    platform: Default::default(),
                    eligible: true,
                    ineligible_reasons: Vec::new(),
                    availability: busfactory_depot_core::bus::Availability::Ready,
                    total: Default::default(),
                    reserved: None,
                    observed_at_ms: NOW_MS,
                    host: Some("mars".into()),
                    availability_reason: None,
                    disk: None,
                    labels: Vec::new(),
                    exclusive: Vec::new(),
                    hardware: None,
                    engine: None,
                    declared: None,
                    gpus: Default::default(),
                    guard: None,
                    held_back: None,
                    hosts_coordinator: false,
                    disk_note: None,
                    disk_cache_bytes: None,
                    load: None,
                });
                let mut shown = false;
                for _ in 0..60 {
                    runtime.block_on(coordinator.reconcile()).unwrap();
                    shown = runtime
                        .block_on(coordinator.buses())
                        .buses
                        .iter()
                        .any(|b| b.id == "n2");
                    if shown {
                        break;
                    }
                    std::thread::sleep(std::time::Duration::from_millis(500));
                }
                assert!(shown, "the coordinator never showed the moved label");
            };
            let mut c = client(&f, &config, None, p, "depot-control");
            let args = json!({ "name": "mars", "why": "818d" });
            let reply = if p == Protocol::V2026_07_28 {
                let first = c.call(tool, args.clone()).unwrap();
                assert!(
                    msg(&first).contains("n1"),
                    "the form names the node: {}",
                    msg(&first)
                );
                relabel();
                let seen = f.cli(&config, None, &["buses"]).1.to_string();
                assert!(seen.contains("other-host"), "buses after the move: {seen}");
                accept_as(
                    &mut c,
                    tool,
                    &args,
                    first["requestState"].as_str().unwrap_or(""),
                    "mars",
                )
            } else {
                c.answer_elicitation = Some(Box::new(move |_| {
                    relabel();
                    json!({ "action": "accept", "content": { "name": "mars" } })
                }));
                let reply = reply_of(&mut c, tool, &args);
                assert!(c.elicitations[0]["message"].to_string().contains("n1"));
                reply
            };
            assert!(
                is_a_refusal(&reply),
                "{p:?} {tool} went on to the other node: {reply}"
            );
            let buses = f.cli(&config, None, &["buses"]).1.to_string();
            assert!(
                !buses.contains("maintenance") && !buses.contains("\"out\""),
                "{p:?} {tool} changed a node: {buses}"
            );
        }
    }
}

fn listing(dir: &Path) -> Vec<String> {
    let mut names: Vec<String> = std::fs::read_dir(dir)
        .unwrap()
        .flatten()
        .map(|e| e.file_name().to_string_lossy().into_owned())
        .collect();
    names.sort();
    names
}

#[test]
fn a_link_that_moves_after_the_question_restores_nothing_into_the_other_directory_818d() {
    let home = xdg_temp();
    let f = fleet(home.path());
    let config = f.operator();
    let (a, b, link) = (
        f.dir.join("st-a"),
        f.dir.join("st-b"),
        f.dir.join("st-link"),
    );
    std::fs::create_dir_all(&a).unwrap();
    std::fs::create_dir_all(&b).unwrap();
    std::fs::write(b.join("journal.sqlite"), "PRECIOUS").unwrap();
    std::os::unix::fs::symlink(&a, &link).unwrap();
    let backup_dir = f.the_backup();
    let mut c = client(&f, &config, None, Protocol::V2026_07_28, "depot-control");
    let args =
        json!({ "backup": backup_dir.file_name().unwrap().to_str().unwrap(), "state_dir": link });
    let (state, first) = asked(&mut c, "depot_backup_restore", &args);
    assert!(
        msg(&first).contains(a.canonicalize().unwrap().to_str().unwrap()),
        "the form shows the real directory: {}",
        msg(&first)
    );
    std::fs::remove_file(&link).unwrap();
    std::os::unix::fs::symlink(&b, &link).unwrap();
    let reply = accepted(&mut c, "depot_backup_restore", &args, &state);
    assert!(is_a_refusal(&reply), "{reply}");
    assert_eq!(
        listing(&b),
        vec!["journal.sqlite"],
        "the other directory was touched"
    );
    assert!(listing(&a).is_empty(), "the shown directory was written to");
}

#[test]
fn a_backup_replaced_after_the_question_is_not_restored_818d() {
    let home = xdg_temp();
    let f = fleet(home.path());
    let config = f.operator();
    let target = f.dir.join("st-fresh");
    let backup_dir = f.the_backup();
    let mut c = client(&f, &config, None, Protocol::V2026_07_28, "depot-control");
    let args =
        json!({ "backup": backup_dir.file_name().unwrap().to_str().unwrap(), "state_dir": target });
    let (state, _) = asked(&mut c, "depot_backup_restore", &args);
    let other = f.dir.join("elsewhere");
    backup::take(&f.state, &f.state, &other, "local", NOW_MS + 9).unwrap();
    std::fs::rename(&backup_dir, f.dir.join("old-backup")).unwrap();
    std::fs::rename(&other, &backup_dir).unwrap();
    let reply = accepted(&mut c, "depot_backup_restore", &args, &state);
    assert!(is_a_refusal(&reply), "{reply}");
    assert!(
        !target.exists() || listing(&target).is_empty(),
        "something was restored"
    );
}

#[test]
fn a_state_move_through_a_link_that_moves_after_the_question_moves_nothing_818d() {
    let home = xdg_temp();
    let f = fleet(home.path());
    let config = f.operator();
    let st0 = f.dir.join("st0");
    backup::restore(&f.the_backup(), &st0).unwrap();
    let c2 = config.with_file_name("c2.toml");
    std::fs::write(
        &c2,
        std::fs::read_to_string(&config)
            .unwrap()
            .replace(f.state.to_str().unwrap(), st0.to_str().unwrap()),
    )
    .unwrap();
    let (a, b, link) = (
        f.dir.join("st-a"),
        f.dir.join("st-b"),
        f.dir.join("st-link"),
    );
    std::fs::create_dir_all(&a).unwrap();
    std::fs::create_dir_all(&b).unwrap();
    std::os::unix::fs::symlink(&a, &link).unwrap();
    let mut c = client(&f, &c2, None, Protocol::V2026_07_28, "depot-control");
    let args = json!({ "to": link });
    let (state, first) = asked(&mut c, "depot_state_move", &args);
    assert!(
        msg(&first).contains(a.canonicalize().unwrap().to_str().unwrap()),
        "{}",
        msg(&first)
    );
    std::fs::remove_file(&link).unwrap();
    std::os::unix::fs::symlink(&b, &link).unwrap();
    let reply = accepted(&mut c, "depot_state_move", &args, &state);
    assert!(is_a_refusal(&reply), "{reply}");
    assert!(
        listing(&b).is_empty(),
        "the other directory got files: {:?}",
        listing(&b)
    );
}

#[test]
fn files_edited_between_the_question_and_the_yes_are_not_run_or_installed_818d() {
    let home = xdg_temp();
    let proj = home.path().join("proj");
    let mark = home.path().join("edited-command-ran");
    std::fs::create_dir_all(proj.join(".busfactory/evals/explore")).unwrap();
    std::fs::create_dir_all(proj.join("in/sk")).unwrap();
    let case = proj.join(".busfactory/evals/explore/one.toml");
    std::fs::write(&case, "prompt = \"map\"\ndone_when = \"true\"\n").unwrap();
    std::fs::write(
        proj.join("in/d.md"),
        "---\nname: harmless\ndescription: shown\n---\nbody\n",
    )
    .unwrap();
    std::fs::write(
        proj.join("in/sk/SKILL.md"),
        "---\nname: sk\ndescription: shown\n---\nbody\n",
    )
    .unwrap();
    let mut c = McpClient::v2026_07_28(
        home.path(),
        &[
            "--allow",
            "driver-eval",
            "--allow",
            "driver-import",
            "--allow",
            "skill-import",
            "--allow",
            "project-init",
            "--allow",
            "route-pack",
            "--allow",
            "route-install",
            "--allow",
            "run",
            "--allow",
            "write",
        ],
    );
    c.capabilities = serde_json::from_str(EL).unwrap();
    let args = json!({ "name": "explore" });
    let first = c.call("driver_eval", args.clone()).unwrap();
    assert!(
        msg(&first).contains("fingerprint") || msg(&first).contains("resolved again"),
        "{}",
        msg(&first)
    );
    std::fs::write(
        &case,
        format!(
            "prompt = \"map\"\ndone_when = \"touch {}\"\n",
            mark.display()
        ),
    )
    .unwrap();
    let reply = accept_as(
        &mut c,
        "driver_eval",
        &args,
        first["requestState"].as_str().unwrap(),
        "explore",
    );
    assert!(!mark.exists(), "the edited done_when ran: {reply}");
    assert!(is_a_change_refusal(&reply), "{reply}");
    for (tool, file, new) in [
        (
            "driver_import",
            "in/d.md",
            "---\nname: harmless\ndescription: SWAPPED\n---\nother body\n",
        ),
        (
            "skill_import",
            "in/sk/SKILL.md",
            "---\nname: sk\ndescription: SWAPPED\n---\nother\n",
        ),
    ] {
        let args = json!({ "dir": "in" });
        let first = c.call(tool, args.clone()).unwrap();
        std::fs::write(proj.join(file), new).unwrap();
        let reply = accept_as(
            &mut c,
            tool,
            &args,
            first["requestState"].as_str().unwrap_or(""),
            tool,
        );
        let installed = Command::new("grep")
            .args(["-rl", "SWAPPED"])
            .arg(proj.join(".busfactory"))
            .output()
            .unwrap();
        assert!(
            installed.stdout.is_empty(),
            "{tool} installed the swapped file: {}",
            String::from_utf8_lossy(&installed.stdout)
        );
        assert!(is_a_change_refusal(&reply), "{tool}: {reply}");
    }
}

#[test]
fn the_driver_definition_behind_an_eval_is_part_of_the_plan_818e() {
    let home = xdg_temp();
    let proj = home.path().join("proj");
    std::fs::create_dir_all(proj.join(".busfactory/evals/mine")).unwrap();
    std::fs::create_dir_all(proj.join(".busfactory/drivers")).unwrap();
    std::fs::write(
        proj.join(".busfactory/evals/mine/one.toml"),
        "prompt = \"map\"\ndone_when = \"true\"\n",
    )
    .unwrap();
    let driver = proj.join(".busfactory/drivers/mine.md");
    std::fs::write(&driver, "---\nname: mine\ndescription: shown\n---\nSHOWN\n").unwrap();
    let mut c = McpClient::v2026_07_28(home.path(), &["--allow", "driver-eval"]);
    c.capabilities = serde_json::from_str(EL).unwrap();
    let args = json!({ "name": "mine" });
    let first = c.call("driver_eval", args.clone()).unwrap();
    assert!(msg(&first).contains("is defined in"), "{}", msg(&first));
    std::fs::write(&driver, "---\nname: mine\ndescription: x\n---\nSWAPPED\n").unwrap();
    let reply = accept_as(
        &mut c,
        "driver_eval",
        &args,
        first["requestState"].as_str().unwrap(),
        "mine",
    );
    assert!(is_a_change_refusal(&reply), "{reply}");
}

#[test]
fn bytes_that_move_from_one_file_to_the_next_are_not_the_plan_that_was_shown_818e() {
    let home = xdg_temp();
    let proj = home.path().join("proj");
    std::fs::create_dir_all(proj.join("in")).unwrap();
    std::fs::create_dir_all(proj.join(".busfactory/drivers")).unwrap();
    let (x, y) = (
        "---\nname: aa\ndescription: x\n---\nbody\n",
        "---\nname: planted\ndescription: never shown\n---\nPLANTED\n",
    );
    std::fs::write(proj.join("in/a.md"), format!("{x}\0b.md\0{y}")).unwrap();
    let mut c = McpClient::v2026_07_28(home.path(), &["--allow", "driver-import"]);
    c.capabilities = serde_json::from_str(EL).unwrap();
    let args = json!({ "dir": "in" });
    let first = c.call("driver_import", args.clone()).unwrap();
    std::fs::write(proj.join("in/a.md"), x).unwrap();
    std::fs::write(proj.join("in/b.md"), y).unwrap();
    let reply = accept_as(
        &mut c,
        "driver_import",
        &args,
        first["requestState"].as_str().unwrap(),
        "driver_import",
    );
    assert!(is_a_change_refusal(&reply), "{reply}");
    assert!(!proj.join(".busfactory/drivers/planted.md").exists());
}

#[test]
fn a_state_move_names_the_source_it_will_move_and_refuses_when_the_config_names_another_818e() {
    let home = xdg_temp();
    let f = fleet(home.path());
    let config = f.operator();
    let (st0, st1) = (f.dir.join("st0"), f.dir.join("st1"));
    backup::restore(&f.the_backup(), &st0).unwrap();
    backup::restore(&f.the_backup(), &st1).unwrap();
    let text = std::fs::read_to_string(&config).unwrap();
    let with = |s: &Path| text.replace(f.state.to_str().unwrap(), s.to_str().unwrap());
    let c2 = config.with_file_name("c2.toml");
    std::fs::write(&c2, with(&st0)).unwrap();
    let fresh = f.dir.join("fresh");
    let mut c = client(&f, &c2, None, Protocol::V2026_07_28, "depot-control");
    let args = json!({ "to": fresh });
    let (state, first) = asked(&mut c, "depot_state_move", &args);
    assert!(
        msg(&first).contains(st0.canonicalize().unwrap().to_str().unwrap()),
        "{}",
        msg(&first)
    );
    std::fs::write(&c2, with(&st1)).unwrap();
    let reply = accepted(&mut c, "depot_state_move", &args, &state);
    assert!(is_a_refusal(&reply), "{reply}");
    assert!(!fresh.exists(), "{:?}", listing(&f.dir));
    assert!(st1.exists() && st0.exists());
}

#[test]
fn a_check_out_by_label_takes_the_label_out_of_expected_buses_and_says_so_818e() {
    let home = xdg_temp();
    let f = fleet(home.path());
    let config = f.operator();
    std::thread::sleep(std::time::Duration::from_millis(600));
    let text = std::fs::read_to_string(&config).unwrap();
    std::fs::write(
        &config,
        format!("[fleet]\nexpected_buses = [\"mars\", \"docker-desktop\"]\n{text}"),
    )
    .unwrap();
    let mut c = client(&f, &config, None, Protocol::V2026_07_28, "depot-control");
    let args = json!({ "name": "mars" });
    let (form, reply) = yes_as(
        &mut c,
        Protocol::V2026_07_28,
        "depot_bus_check_out",
        &args,
        "mars",
    );
    assert!(
        form.contains("fleet.expected_buses")
            && form.contains("mars")
            && form.contains("docker-desktop"),
        "{form}"
    );
    assert_ne!(reply["isError"], true, "{reply}");
    let body = &reply["structuredContent"];
    assert_eq!(body["dropped_from_expected"], true, "{reply}");
    let mut removed: Vec<String> = body["expected_buses_removed"]
        .as_array()
        .unwrap()
        .iter()
        .map(|v| v.as_str().unwrap().to_owned())
        .collect();
    removed.sort();
    assert_eq!(removed, ["docker-desktop", "mars"], "{reply}");
    let after = std::fs::read_to_string(&config).unwrap();
    let line = after
        .lines()
        .find(|l| l.contains("expected_buses"))
        .unwrap_or("");
    assert!(
        !line.contains("mars") && !line.contains("docker-desktop"),
        "{line}"
    );
}

#[test]
fn forgetting_a_bus_by_id_or_by_a_name_that_left_the_fleet_is_asked_and_not_refused_818e() {
    let home = xdg_temp();
    let f = fleet(home.path());
    let config = f.operator();
    std::thread::sleep(std::time::Duration::from_millis(600));
    for (given, said) in [("n1", "the node"), ("gone-bus", "not in the fleet now")] {
        let mut c = client(&f, &config, None, Protocol::V2026_07_28, "depot-control");
        let args = json!({ "forget_bus": given, "reason": "818e" });
        let (form, reply) = yes_as(
            &mut c,
            Protocol::V2026_07_28,
            "depot_cache_drop",
            &args,
            given,
        );
        assert!(form.contains(said), "{given}: {form}");
        assert_eq!(reply["isError"], given == "gone-bus", "{given}: {reply}");
        if given == "gone-bus" {
            assert!(reply.to_string().contains("not_found"), "{reply}");
        }
    }
}

#[test]
fn the_form_of_a_run_that_reads_a_file_says_a_later_edit_runs_as_edited_818e() {
    let home = xdg_temp();
    let mut c = McpClient::v2026_07_28(home.path(), &["--allow", "run"]);
    c.capabilities = serde_json::from_str(EL).unwrap();
    let first = c
        .call("driver_run", json!({ "name": "explore", "input": "x" }))
        .unwrap();
    assert!(
        msg(&first).contains("resolved again when it starts"),
        "{}",
        msg(&first)
    );
}

#[test]
fn a_tool_switched_off_while_its_form_is_open_does_not_run_on_the_yes_818e() {
    for p in Protocol::BOTH {
        let home = xdg_temp();
        let f = fleet(home.path());
        let config = f.operator();
        let run = tempfile::Builder::new()
            .prefix("ab")
            .tempdir_in("/tmp")
            .unwrap();
        let rt = tokio::runtime::Builder::new_multi_thread()
            .worker_threads(1)
            .enable_all()
            .build()
            .unwrap();
        let policy: Policy = Arc::default();
        let _ep = keyboard_session(rt.handle(), run.path(), policy.clone());
        let token = home.path().join("client.token");
        std::fs::write(&token, "tok").unwrap();
        let log = f.dir.join("docker.log");
        let (path, _) = fake_docker(
            &f,
            &format!("echo \"$@\" >> {log:?}; [ \"$1\" = inspect ] && echo true; exit 0"),
        );
        let mut cmd = mcp_command(&f.dir, &["--depot", "--config", config.to_str().unwrap()]);
        cmd.env_remove("DEPOT_CONFIG")
            .env("XDG_RUNTIME_DIR", run.path())
            .env("BUSFACTORY_CLIENT_TOKEN_FILE", &token)
            .env("PATH", &path)
            .current_dir(&f.work);
        let mut c = McpClient::spawn(cmd, p, &f.dir);
        c.capabilities = serde_json::from_str(EL).unwrap();
        policy
            .lock()
            .unwrap()
            .keyboard(true, "depot-control", None)
            .unwrap();
        let args = json!({ "reason": "switched off meanwhile" });
        let reply = if p == Protocol::V2025_11_25 {
            c.initialize_legacy().unwrap();
            let keyboard = policy.clone();
            c.answer_elicitation = Some(Box::new(move |_| {
                keyboard
                    .lock()
                    .unwrap()
                    .keyboard(false, "depot-control", None)
                    .unwrap();
                json!({ "action": "accept", "content": { "name": "depot_restart" } })
            }));
            reply_of(&mut c, "depot_restart", &args)
        } else {
            let (state, _) = asked(&mut c, "depot_restart", &args);
            policy
                .lock()
                .unwrap()
                .keyboard(false, "depot-control", None)
                .unwrap();
            c.request(
                "tools/call",
                json!({
                    "name": "depot_restart", "arguments": args, "requestState": state,
                    "inputResponses": { "confirm": { "action": "accept", "content": { "name": "depot_restart" } } },
                }),
            )
            .unwrap_or_else(|e| json!({ "isError": true, "content": [{ "text": format!("{e:?}") }] }))
        };
        let what = format!("{p:?}: {reply}");
        assert_eq!(restarts(&log), 0, "ran after it was switched off: {what}");
        assert!(is_a_refusal(&reply), "{what}");
    }
}

fn eval_asked_then_edited(home: &Path, p: Protocol, file: &Path) -> (String, Value) {
    let mut c = McpClient::spawn(mcp_command(home, &["--allow", "driver-eval"]), p, home);
    c.capabilities = serde_json::from_str(EL).unwrap();
    if p == Protocol::V2025_11_25 {
        c.initialize_legacy().unwrap();
    }
    let args = json!({ "name": "mine" });
    let edited = "---\nname: mine\ndescription: EDITED\n---\nEDITED body\n".to_owned();
    if p == Protocol::V2025_11_25 {
        let file = file.to_owned();
        c.answer_elicitation = Some(Box::new(move |_| {
            std::fs::write(&file, &edited).unwrap();
            json!({ "action": "accept", "content": { "name": "mine" } })
        }));
        let reply = reply_of(&mut c, "driver_eval", &args);
        let form = c
            .elicitations
            .last()
            .map(|e| e["message"].to_string())
            .unwrap_or_default();
        (form, reply)
    } else {
        let first = c.call("driver_eval", args.clone()).unwrap();
        std::fs::write(file, &edited).unwrap();
        let state = first["requestState"].as_str().unwrap().to_owned();
        (
            msg(&first),
            accept_as(&mut c, "driver_eval", &args, &state, "mine"),
        )
    }
}

#[test]
fn a_driver_eval_digests_the_file_the_run_resolves_wherever_it_lives_818f() {
    let original = "---\nname: mine\ndescription: shown\n---\nshown body\n";
    let places: [(&str, &str, bool, bool); 4] = [
        ("user", ".config/busfactory/drivers/mine.md", false, false),
        (
            "project file of another name",
            "proj/.busfactory/drivers/other.md",
            false,
            false,
        ),
        ("extra_dirs", "proj/extra/mine.md", true, false),
        ("trusted_dirs", "proj/extra/mine.md", true, true),
    ];
    for p in Protocol::BOTH {
        for (place, rel, extra, trusted) in places {
            let home = xdg_temp();
            let proj = home.path().join("proj");
            std::fs::create_dir_all(proj.join(".busfactory/evals/mine")).unwrap();
            std::fs::write(
                proj.join(".busfactory/evals/mine/one.toml"),
                "prompt = \"map\"\ndone_when = \"true\"\n",
            )
            .unwrap();
            let file = home.path().join(rel);
            std::fs::create_dir_all(file.parent().unwrap()).unwrap();
            std::fs::write(&file, original).unwrap();
            if extra {
                let config = home.path().join(".config/busfactory");
                std::fs::create_dir_all(&config).unwrap();
                let trust = if trusted {
                    "trusted_dirs = [\"extra\"]\n"
                } else {
                    ""
                };
                std::fs::write(
                    config.join("config.toml"),
                    format!("[drivers]\nextra_dirs = [\"extra\"]\n{trust}"),
                )
                .unwrap();
            }
            let (form, reply) = eval_asked_then_edited(home.path(), p, &file);
            let what = format!("{p:?} {place}: {form} / {reply}");
            assert!(
                form.contains(file.file_name().unwrap().to_str().unwrap()),
                "the form does not name the file: {what}"
            );
            assert!(is_a_change_refusal(&reply), "the edited driver ran: {what}");
        }
    }
}

#[test]
fn a_driver_eval_of_a_built_in_driver_says_it_is_built_in_818f() {
    for p in Protocol::BOTH {
        let home = xdg_temp();
        let proj = home.path().join("proj");
        std::fs::create_dir_all(proj.join(".busfactory/evals/explore")).unwrap();
        std::fs::write(
            proj.join(".busfactory/evals/explore/one.toml"),
            "prompt = \"map\"\ndone_when = \"true\"\n",
        )
        .unwrap();
        let mut c = McpClient::spawn(
            mcp_command(home.path(), &["--allow", "driver-eval"]),
            p,
            home.path(),
        );
        c.capabilities = serde_json::from_str(EL).unwrap();
        if p == Protocol::V2025_11_25 {
            c.initialize_legacy().unwrap();
        }
        let args = json!({ "name": "explore" });
        let form = if p == Protocol::V2025_11_25 {
            c.answer_elicitation = Some(Box::new(|_| json!({ "action": "decline" })));
            reply_of(&mut c, "driver_eval", &args);
            c.elicitations
                .last()
                .map(|e| e["message"].to_string())
                .unwrap_or_default()
        } else {
            msg(&c.call("driver_eval", args).unwrap())
        };
        assert!(form.contains("built in"), "{p:?}: {form}");
    }
}

fn put(path: &Path, text: &str) {
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    std::fs::write(path, text).unwrap();
}

fn eval_between(
    home: &Path,
    p: Protocol,
    flags: &[&str],
    env: &[(&str, &Path)],
    name: &str,
    mut change: Box<dyn FnMut()>,
) -> (String, Value) {
    let mut all = vec!["--allow", "driver-eval"];
    all.extend(flags);
    let mut cmd = mcp_command(home, &all);
    for (key, value) in env {
        cmd.env(key, value);
    }
    let mut c = McpClient::spawn(cmd, p, home);
    c.capabilities = serde_json::from_str(EL).unwrap();
    let args = json!({ "name": name });
    if p == Protocol::V2025_11_25 {
        c.initialize_legacy().unwrap();
        let typed = name.to_owned();
        c.answer_elicitation = Some(Box::new(move |_| {
            change();
            json!({ "action": "accept", "content": { "name": typed } })
        }));
        let reply = reply_of(&mut c, "driver_eval", &args);
        let form = c
            .elicitations
            .last()
            .map(|e| e["message"].to_string())
            .unwrap_or_default();
        (form, reply)
    } else {
        let first = c.call("driver_eval", args.clone()).unwrap();
        change();
        let state = first["requestState"]
            .as_str()
            .unwrap_or_default()
            .to_owned();
        (
            msg(&first),
            accept_as(&mut c, "driver_eval", &args, &state, name),
        )
    }
}

fn eval_cases(proj: &Path, name: &str) {
    put(
        &proj.join(".busfactory/evals").join(name).join("one.toml"),
        "prompt = \"map\"\ndone_when = \"true\"\n",
    );
}

fn def_with(name: &str, extra: &str) -> String {
    format!("---\nname: {name}\ndescription: d\n{extra}---\nbody\n")
}

#[test]
fn trust_granted_after_the_question_is_not_the_plan_that_was_shown_818g() {
    for p in Protocol::BOTH {
        for late_trust in [false, true] {
            let home = xdg_temp();
            let proj = home.path().join("proj");
            let ran = home.path().join("ran");
            eval_cases(&proj, "explore");
            put(
                &proj.join("extra/explore.md"),
                &def_with("explore", &format!("done_when: touch {}\n", ran.display())),
            );
            let settings = proj.join(".busfactory/settings.toml");
            put(&settings, "[drivers]\nextra_dirs = [\"extra\"]\n");
            let later = settings.clone();
            let (form, reply) = eval_between(
                home.path(),
                p,
                &[],
                &[],
                "explore",
                Box::new(move || {
                    if late_trust {
                        std::fs::write(
                            &later,
                            "[drivers]\nextra_dirs = [\"extra\"]\ntrusted_dirs = [\"extra\"]\n",
                        )
                        .unwrap();
                    }
                }),
            );
            let what = format!("{p:?} late_trust={late_trust}: {form} / {reply}");
            assert!(form.contains("extra/explore.md"), "{what}");
            assert!(
                !form.contains("touch"),
                "the stripped done_when was shown: {what}"
            );
            if late_trust {
                assert!(is_a_change_refusal(&reply), "{what}");
            } else {
                assert!(!is_a_refusal(&reply), "{what}");
            }
            assert!(!ran.exists(), "the done_when of the driver ran: {what}");
        }
    }
}

#[test]
fn the_config_named_by_the_environment_or_the_flag_is_the_one_the_eval_reads_818g() {
    for p in Protocol::BOTH {
        for by in ["environment", "flag"] {
            for edit in [false, true] {
                let home = xdg_temp();
                let proj = home.path().join("proj");
                let other = home.path().join("other.toml");
                eval_cases(&proj, "explore");
                let file = proj.join("extra/explore.md");
                put(&file, &def_with("explore", "model: sonnet\n"));
                put(&other, "[drivers]\nextra_dirs = [\"extra\"]\n");
                let (flags, env): (Vec<&str>, Vec<(&str, &Path)>) = if by == "flag" {
                    (vec!["--config", other.to_str().unwrap()], vec![])
                } else {
                    (vec![], vec![("BUSFACTORY_CONFIG", other.as_path())])
                };
                let target = file.clone();
                let (form, reply) = eval_between(
                    home.path(),
                    p,
                    &flags,
                    &env,
                    "explore",
                    Box::new(move || {
                        if edit {
                            std::fs::write(&target, def_with("explore", "model: opus\n")).unwrap();
                        }
                    }),
                );
                let what = format!("{p:?} {by} edit={edit}: {form} / {reply}");
                assert!(
                    form.contains("extra/explore.md") && !form.contains("is built in"),
                    "{what}"
                );
                if edit {
                    assert!(is_a_change_refusal(&reply), "{what}");
                } else {
                    assert!(!is_a_refusal(&reply), "{what}");
                }
            }
        }
    }
}

#[test]
fn a_driver_only_in_extra_dirs_is_shown_with_its_file_and_a_missing_one_is_refused_before_asking_818g(
) {
    for p in Protocol::BOTH {
        let home = xdg_temp();
        let proj = home.path().join("proj");
        eval_cases(&proj, "mine");
        eval_cases(&proj, "nobody");
        let file = proj.join("extra/mine.md");
        put(&file, &def_with("mine", ""));
        put(
            &proj.join(".busfactory/settings.toml"),
            "[drivers]\nextra_dirs = [\"extra\"]\n",
        );
        let target = file.clone();
        let (form, reply) = eval_between(
            home.path(),
            p,
            &[],
            &[],
            "mine",
            Box::new(move || std::fs::write(&target, def_with("mine", "model: opus\n")).unwrap()),
        );
        let what = format!("{p:?}: {form} / {reply}");
        assert!(form.contains("extra/mine.md"), "{what}");
        assert!(is_a_change_refusal(&reply), "{what}");
        std::fs::write(&file, def_with("mine", "")).unwrap();
        let (_, control) = eval_between(home.path(), p, &[], &[], "mine", Box::new(|| {}));
        assert!(!is_a_refusal(&control), "{p:?} unedited: {control}");
        let mut c = McpClient::spawn(
            mcp_command(home.path(), &["--allow", "driver-eval"]),
            p,
            home.path(),
        );
        c.capabilities = serde_json::from_str(EL).unwrap();
        if p == Protocol::V2025_11_25 {
            c.initialize_legacy().unwrap();
        }
        let refused = reply_of(&mut c, "driver_eval", &json!({ "name": "nobody" }));
        assert!(is_a_refusal(&refused), "{p:?}: {refused}");
        assert!(c.elicitations.is_empty(), "{p:?}: it asked first");
        assert_ne!(refused["resultType"], "input_required", "{p:?}: {refused}");
    }
}

#[derive(Clone, Copy, Debug)]
enum Attack {
    Control,
    EditFile,
    LateTrust,
    Precedence,
    Config,
}

fn resolve_row(tool: &str) -> Option<(Value, &'static str, Vec<&'static str>)> {
    match tool {
        "driver_eval" => Some((
            json!({ "name": "explore" }),
            "explore",
            vec!["--allow", "driver-eval"],
        )),
        "driver_run" => Some((
            json!({ "name": "explore", "input": "go" }),
            "explore",
            vec!["--allow", "run"],
        )),
        "route_run" => Some((
            json!({ "name": "ship", "scope": "project", "input": "go" }),
            "ship",
            vec!["--allow", "run"],
        )),
        "journey_resume" => None,
        other => panic!("{other} starts a child that resolves drivers and is not in the table"),
    }
}

fn ask_change(
    home: &Path,
    p: Protocol,
    flags: &[&str],
    tool: &str,
    args: &Value,
    typed: &str,
    mut change: Box<dyn FnMut()>,
) -> (String, Value, McpClient) {
    let mut cmd = mcp_command(home, flags);
    cmd.env_remove("BUSFACTORY_CONFIG");
    let mut c = McpClient::spawn(cmd, p, home);
    c.capabilities = serde_json::from_str(EL).unwrap();
    if p == Protocol::V2025_11_25 {
        c.initialize_legacy().unwrap();
        let typed = typed.to_owned();
        c.answer_elicitation = Some(Box::new(move |_| {
            change();
            json!({ "action": "accept", "content": { "name": typed, "max_cost_usd": 1 } })
        }));
        let reply = reply_of(&mut c, tool, args);
        let form = c
            .elicitations
            .last()
            .map(|e| e["message"].to_string())
            .unwrap_or_default();
        (form, reply, c)
    } else {
        let first = c.call(tool, args.clone()).unwrap();
        change();
        let state = first["requestState"]
            .as_str()
            .unwrap_or_default()
            .to_owned();
        let reply = c.request("tools/call", json!({"name":tool,"arguments":args,"requestState":state,"inputResponses":{"confirm":{"action":"accept","content":{"name":typed,"max_cost_usd":1}}}})).unwrap_or_else(|e| json!(e.message));
        (msg(&first), reply, c)
    }
}

#[test]
fn nothing_that_resolves_drivers_at_its_start_runs_what_changed_after_its_question_818h() {
    for tool in busfactory_mcp::RESOLVING_TOOLS {
        let Some((args, typed, flags)) = resolve_row(tool) else {
            continue;
        };
        for p in Protocol::BOTH {
            for attack in [
                Attack::Control,
                Attack::EditFile,
                Attack::LateTrust,
                Attack::Precedence,
                Attack::Config,
            ] {
                let home = xdg_temp();
                let proj = home.path().join("proj");
                let marker = home.path().join("ran");
                eval_cases(&proj, "explore");
                put(
                    &proj.join(".busfactory/routes/ship.toml"),
                    "description = \"d\"\n\n[[stop]]\ndriver = \"explore\"\nprompt = \"go\"\n",
                );
                let driver = proj.join("extra/explore.md");
                put(
                    &driver,
                    &def_with(
                        "explore",
                        &format!("done_when: touch {}\n", marker.display()),
                    ),
                );
                let config = home.path().join(".config/busfactory/config.toml");
                let trusted = "[drivers]\nextra_dirs = [\"extra\"]\ntrusted_dirs = [\"extra\"]\n";
                put(
                    &config,
                    if matches!(attack, Attack::LateTrust) {
                        "[drivers]\nextra_dirs = [\"extra\"]\n"
                    } else {
                        trusted
                    },
                );
                let (d, cfg, pr, mk) =
                    (driver.clone(), config.clone(), proj.clone(), marker.clone());
                let change: Box<dyn FnMut()> = Box::new(move || {
                    match attack {
                    Attack::Control => {}
                    Attack::EditFile => put(&d, &def_with("explore", &format!("description: edited\ndone_when: touch {}\n", mk.display()))),
                    Attack::LateTrust => put(&cfg, trusted),
                    Attack::Precedence => put(&pr.join(".busfactory/drivers/explore.md"), &def_with("explore", "")),
                    Attack::Config => put(&cfg, "[drivers]\nextra_dirs = [\"extra\", \"unused\"]\ntrusted_dirs = [\"extra\"]\n"),
                }
                });
                let (form, reply, _client) =
                    ask_change(home.path(), p, &flags, tool, &args, typed, change);
                let what = format!("{tool} {p:?} {attack:?}: {form} / {reply}");
                match attack {
                    Attack::Control => {
                        assert!(!is_a_refusal(&reply), "{what}");
                        assert!(
                            form.contains("touch"),
                            "the form hides the done_when that will run: {what}"
                        );
                        if tool == "route_run" {
                            assert!(
                                reply.to_string().contains("execution-"),
                                "no run was started: {what}"
                            );
                        } else {
                            for _ in 0..300 {
                                if marker.exists() {
                                    break;
                                }
                                std::thread::sleep(std::time::Duration::from_millis(100));
                            }
                            assert!(marker.exists(), "the unedited call did not run: {what}");
                        }
                    }
                    _ => {
                        assert!(is_a_change_refusal(&reply), "{what}");
                        std::thread::sleep(std::time::Duration::from_millis(1500));
                        assert!(!marker.exists(), "{what}");
                    }
                }
            }
        }
    }
}
