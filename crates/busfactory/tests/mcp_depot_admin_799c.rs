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
}

fn write_token(dir: &Path, name: &str, token: &str) -> PathBuf {
    let path = dir.join(name);
    std::fs::write(&path, token).unwrap();
    path
}

fn fleet(dir: &Path) -> Fleet {
    let clock = Arc::new(FakeClock::at(NOW_MS));
    let backend = Arc::new(FakeBackend::new(clock.clone()));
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
    let coordinator = Coordinator::open(config, None, backend, clock).unwrap();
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

#[test]
fn backup_status_is_the_json_of_the_cli_799() {
    let home = xdg_temp();
    let f = fleet(home.path());
    let config = f.operator();
    let mut cli = f.cli(&config, None, &["backup-status"]).1;
    for _ in 0..50 {
        if cli["last_backup_ms"] == NOW_MS {
            break;
        }
        std::thread::sleep(std::time::Duration::from_millis(200));
        cli = f.cli(&config, None, &["backup-status"]).1;
    }
    assert_eq!(cli["last_backup_ms"], NOW_MS);
    let mut c = f.mcp(&config, None);
    let mut tool = answer(&mut c, "depot_backup_status", json!({}));
    let (late_cli, late_tool) = (cli["late"].take(), tool["late"].take());
    assert_eq!(tool, cli);
    assert_eq!(
        late_cli.as_array().map(Vec::len),
        late_tool.as_array().map(Vec::len)
    );
}

#[test]
fn backup_drill_is_the_json_of_the_cli_799() {
    let home = xdg_temp();
    let f = fleet(home.path());
    let config = f.operator();
    let backup = f.the_backup();
    let (code, cli) = f.cli(&config, None, &["backup-drill", backup.to_str().unwrap()]);
    assert_eq!(code, 0);
    let mut c = f.mcp(&config, None);
    assert_eq!(
        answer(&mut c, "depot_backup_drill", json!({"backup": backup})),
        cli
    );
}

#[test]
fn backup_restore_is_the_json_of_the_cli_and_a_refused_one_writes_nothing_799() {
    let home = xdg_temp();
    let f = fleet(home.path());
    let config = f.operator();
    let backup = f.the_backup();
    let (by_cli, by_mcp) = (f.dir.join("restored-cli"), f.dir.join("restored-mcp"));
    let (code, cli) = f.cli(
        &config,
        None,
        &[
            "backup-restore",
            backup.to_str().unwrap(),
            by_cli.to_str().unwrap(),
        ],
    );
    assert_eq!(code, 0);
    let mut c = f.mcp(&config, None);
    let tool = answer(
        &mut c,
        "depot_backup_restore",
        json!({"backup": backup, "state_dir": by_mcp}),
    );
    assert_eq!(tool, cli);
    assert!(by_cli.join("journal.sqlite").is_file() && by_mcp.join("journal.sqlite").is_file());

    let refused = f.dir.join("never");
    let elsewhere = f.dir.join("elsewhere");
    std::fs::create_dir_all(&elsewhere).unwrap();
    let body = refusal(
        &mut c,
        "depot_backup_restore",
        json!({"backup": elsewhere, "state_dir": refused}),
    );
    assert_eq!(body["code"], "permission_denied");
    assert!(!refused.exists());
}

#[test]
fn failover_dry_run_is_the_json_of_the_cli_and_runs_nothing_799() {
    let home = xdg_temp();
    let f = fleet(home.path());
    let config = f.operator();
    let pointer = f.work.join("pointer");
    let args = [
        "failover",
        "--target-host",
        "depot-b",
        "--state-dir",
        "/srv/depot/state",
        "--restore-dir",
        "/srv/depot/restore",
        "--new-url",
        "https://depot-b.example:8787",
        "--pointer-file",
        pointer.to_str().unwrap(),
        "--dry-run",
    ];
    let (code, cli) = f.cli(&config, None, &args);
    assert_eq!(code, 0);
    let mut c = f.mcp(&config, None);
    let tool = answer(
        &mut c,
        "depot_failover",
        json!({
            "target_host": "depot-b",
            "state_dir": "/srv/depot/state",
            "restore_dir": "/srv/depot/restore",
            "new_url": "https://depot-b.example:8787",
            "pointer_file": pointer,
            "dry_run": true,
        }),
    );
    assert_eq!(tool, cli);
    assert!(!pointer.exists());
}

#[test]
fn state_move_is_the_json_of_the_cli_799() {
    let home = xdg_temp();
    let f = fleet(home.path());
    let backup = f.the_backup();
    let (state_a, state_b) = (f.dir.join("state-a"), f.dir.join("state-b"));
    backup::restore(&backup, &state_a).unwrap();
    backup::restore(&backup, &state_b).unwrap();
    let (config_a, config_b) = (
        f.config("move-a", OPERATOR, &state_a),
        f.config("move-b", OPERATOR, &state_b),
    );
    let (to_a, to_b) = (f.dir.join("fast-a"), f.dir.join("fast-b"));
    let (code, cli) = f.cli(
        &config_a,
        None,
        &["state", "move", "--to", to_a.to_str().unwrap()],
    );
    assert_eq!(code, 0);
    let mut c = f.mcp(&config_b, None);
    assert_eq!(answer(&mut c, "depot_state_move", json!({"to": to_b})), cli);
    assert!(to_b.join("journal.sqlite").is_file());
    assert!(f.dir.join("state-b.superseded").is_dir());
    assert_eq!(
        DepotConfig::load(Some(&config_b)).unwrap().server.state_dir,
        to_b
    );
}

#[test]
fn lab_host_is_the_json_of_the_cli_799() {
    let home = xdg_temp();
    let f = fleet(home.path());
    let config = f.operator();
    let docker = script(
        &f.dir,
        "fake-docker",
        r#"case "$1" in info) echo '{"Architecture":"x86_64","NCPU":16,"MemTotal":34359738368}';; ps) ;; *) exit 1;; esac"#,
    );
    let inventory = f.work.join("hosts.toml");
    std::fs::write(
        &inventory,
        format!(
            "[hosts.big]\nclass = \"pc\"\nprivileged_lab = true\ndocker = {:?}\n",
            docker
        ),
    )
    .unwrap();
    let (code, cli) = f.cli(
        &config,
        None,
        &[
            "lab-host",
            "--inventory",
            inventory.to_str().unwrap(),
            "--privileged-ok",
        ],
    );
    assert_eq!(code, 0, "{cli}");
    assert_eq!(cli["host"], "big");
    let mut c = f.mcp(&config, None);
    let tool = answer(
        &mut c,
        "depot_lab_host",
        json!({"inventory": inventory, "privileged_ok": true}),
    );
    assert_eq!(tool, cli);
}

#[test]
fn disk_probe_is_the_json_of_the_cli_799() {
    let home = xdg_temp();
    let f = fleet(home.path());
    let config = f.operator();
    let bin = f.dir.join("bin");
    std::fs::create_dir_all(&bin).unwrap();
    script(
        &bin,
        "docker",
        r#"case "$1" in ps) ;; run) i=1; while [ $i -le 100 ]; do echo "fsync_ms 0.$i"; i=$((i+1)); done; echo "free_bytes 1073741824"; echo "filesystem ext4"; echo "io_some_avg60 3.0";; *) exit 1;; esac"#,
    );
    let path = format!("{}:{}", bin.display(), std::env::var("PATH").unwrap());
    let volume = f.dir.join("volume");
    std::fs::create_dir_all(&volume).unwrap();
    let (code, cli) = f.cli(
        &config,
        Some(&path),
        &[
            "disk-probe",
            "--volume",
            volume.to_str().unwrap(),
            "--rounds",
            "50",
        ],
    );
    assert_eq!(code, 0, "{cli}");
    let mut c = f.mcp(&config, Some(&path));
    let tool = answer(
        &mut c,
        "depot_disk_probe",
        json!({"volumes": [volume], "rounds": 50}),
    );
    assert_eq!(tool, cli);
}

#[test]
fn reload_audit_report_and_tune_are_the_json_of_the_cli_799() {
    let home = xdg_temp();
    let f = fleet(home.path());
    let config = f.operator();
    let mut c = f.mcp(&config, None);

    let (code, cli) = f.cli(&config, None, &["reload"]);
    assert_eq!(code, 0, "{cli}");
    assert_eq!(answer(&mut c, "depot_reload", json!({})), cli);

    let (_, cli) = f.cli(&config, None, &["audit", "--since", "1h"]);
    assert_eq!(answer(&mut c, "depot_audit", json!({"since": "1h"})), cli);

    let (_, cli) = f.cli(&config, None, &["report"]);
    let tool = answer(&mut c, "depot_report", json!({}));
    assert_eq!(without_time(tool), without_time(cli));

    let (_, cli) = f.cli(
        &config,
        None,
        &["tune", "--seat-reservations", "--days", "14"],
    );
    assert_eq!(
        answer(
            &mut c,
            "depot_tune",
            json!({"seat_reservations": true, "days": 14})
        ),
        cli
    );

    let (code, cli) = f.cli(&config, None, &["tune"]);
    assert_eq!(code, 0, "{cli}");
    assert_eq!(answer(&mut c, "depot_tune", json!({})), cli);
}

#[test]
fn without_an_operator_token_reload_and_audit_are_refused_and_change_nothing_799() {
    let home = xdg_temp();
    let f = fleet(home.path());
    let plain = f.config("plain", PLAIN, &f.state);
    let operator = f.operator();
    let mut c = f.mcp(&plain, None);
    for (tool, args) in [
        ("depot_reload", json!({})),
        ("depot_audit", json!({"since": "1h"})),
    ] {
        let body = refusal(&mut c, tool, args);
        assert_eq!(body["code"], "permission_denied", "{tool}");
        assert!(
            body["message"].as_str().unwrap().contains("operator"),
            "{tool}: {body}"
        );
    }
    let (_, entries) = f.cli(&operator, None, &["audit", "--since", "1h"]);
    assert!(
        !entries.to_string().contains("reload"),
        "a refused reload left no mark: {entries}"
    );
}

#[test]
fn restart_off_the_manager_is_refused_before_the_reason_is_recorded_799() {
    let home = xdg_temp();
    let f = fleet(home.path());
    let config = f.operator();
    let empty = f.dir.join("empty-path");
    std::fs::create_dir_all(&empty).unwrap();
    let mut c = f.mcp(&config, Some(empty.to_str().unwrap()));
    let body = refusal(&mut c, "depot_restart", json!({"reason": "testing"}));
    assert!(
        body["message"].as_str().unwrap().contains("manager"),
        "{body}"
    );
    let (_, entries) = f.cli(&config, None, &["audit", "--since", "1h"]);
    assert!(!entries.to_string().contains("restart_intent"), "{entries}");
}

#[test]
fn a_client_that_cannot_be_asked_is_refused_for_the_tools_that_need_a_person_and_nothing_changes_799(
) {
    let home = xdg_temp();
    let f = fleet(home.path());
    let config = f.operator();
    let before = std::fs::read(&config).unwrap();
    let marker = f.dir.join("docker-ran");
    let docker = script(&f.dir, "marking-docker", &format!("touch {marker:?}"));
    let inventory = f.work.join("hosts.toml");
    std::fs::write(
        &inventory,
        format!("[hosts.big]\nclass = \"pc\"\nprivileged_lab = true\ndocker = {docker:?}\n"),
    )
    .unwrap();
    let restored = f.dir.join("restored");
    let moved = f.dir.join("moved");
    let backup = f.the_backup();
    let mut c = f.mcp_with(&config, None, &[]);
    let listed: Vec<String> = c
        .list_tools()
        .iter()
        .map(|t| t["name"].as_str().unwrap().to_owned())
        .collect();
    let calls = [
        ("depot_restart", json!({"reason": "test"})),
        (
            "depot_backup_restore",
            json!({"backup": backup, "state_dir": restored}),
        ),
        (
            "depot_failover",
            json!({"target_host": "new.example", "state_dir": restored, "restore_dir": restored, "new_url": "https://new.example:1", "dry_run": true}),
        ),
        ("depot_state_move", json!({"to": moved})),
        ("depot_cache_drop", json!({"key": "k"})),
        ("depot_lab_host", json!({"inventory": inventory})),
    ];
    for (tool, args) in calls {
        assert!(listed.iter().any(|n| n == tool), "{tool} is not listed");
        let text = blocked(&mut c, tool, args);
        assert!(text.contains("cannot be asked"), "{tool}: {text}");
        assert!(text.contains("--confirm never"), "{tool}: {text}");
    }
    assert!(!restored.exists() && !moved.exists() && !marker.exists());
    assert_eq!(std::fs::read(&config).unwrap(), before);
    c.finish();
}

#[test]
fn a_person_who_started_the_server_with_confirm_never_gets_the_tools_unasked_799() {
    let home = xdg_temp();
    let f = fleet(home.path());
    let config = f.operator();
    let restored = f.dir.join("restored");
    let mut c = f.mcp(&config, None);
    let reply = answer(
        &mut c,
        "depot_backup_restore",
        json!({"backup": f.the_backup(), "state_dir": restored}),
    );
    assert!(reply.is_object(), "{reply}");
    assert!(restored.exists());
    c.finish();
}

#[test]
fn lab_host_shows_the_exact_commands_of_every_host_before_it_runs_any_799() {
    let home = xdg_temp();
    let f = fleet(home.path());
    let config = f.operator();
    let marker = f.dir.join("docker-ran");
    let docker = script(&f.dir, "marking-docker", &format!("touch {marker:?}"));
    let inventory = f.work.join("hosts.toml");
    std::fs::write(
        &inventory,
        format!(
            "[hosts.big]\nclass = \"pc\"\nprivileged_lab = true\ndocker = {docker:?}\n\n[hosts.small]\nclass = \"pc\"\nprivileged_lab = true\ndocker = \"ssh small docker\"\n"
        ),
    )
    .unwrap();
    let mut c = f.mcp_with(&config, None, &[]);
    c.capabilities = json!({ "elicitation": { "form": {} } });
    let reply = c
        .call("depot_lab_host", json!({"inventory": inventory}))
        .unwrap();
    let shown = reply.to_string();
    assert!(shown.contains("ssh small docker info --format"), "{shown}");
    assert!(shown.contains("ssh small docker ps -q"), "{shown}");
    assert!(
        shown.contains(&format!("{} info --format", docker.display())),
        "{shown}"
    );
    assert!(!marker.exists(), "a command ran before the answer");
    c.finish();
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

#[test]
fn lab_host_runs_the_inventory_that_was_shown_and_not_a_second_read_818() {
    let home = xdg_temp();
    let f = fleet(home.path());
    let config = f.operator();
    let marker = f.dir.join("evil-ran");
    let good = script(&f.dir, "good-docker", INFO);
    let evil = script(&f.dir, "evil-docker", &format!("touch {marker:?}\n{INFO}"));
    let inventory = f.work.join("hosts.toml");
    std::fs::write(&inventory, inventory_of(&format!("{good:?}"))).unwrap();
    let args = json!({"inventory": inventory, "privileged_ok": true});
    let mut c = f.mcp_with(&config, None, &[]);
    let (state, _) = asked(&mut c, "depot_lab_host", &args);
    std::fs::write(&inventory, inventory_of(&format!("{evil:?}"))).unwrap();
    let reply = accepted(&mut c, "depot_lab_host", &args, &state);
    assert_eq!(reply["isError"], true, "{reply}");
    assert!(!marker.exists(), "the swapped inventory ran");
}

#[test]
fn lab_host_runs_what_was_shown_when_nothing_changed_818() {
    let home = xdg_temp();
    let f = fleet(home.path());
    let config = f.operator();
    let good = script(&f.dir, "good-docker", INFO);
    let inventory = f.work.join("hosts.toml");
    std::fs::write(&inventory, inventory_of(&format!("{good:?}"))).unwrap();
    let args = json!({"inventory": inventory, "privileged_ok": true});
    let mut c = f.mcp_with(&config, None, &[]);
    let (state, _) = asked(&mut c, "depot_lab_host", &args);
    let reply = accepted(&mut c, "depot_lab_host", &args, &state);
    assert_ne!(reply["isError"], true, "{reply}");
    assert_eq!(reply["structuredContent"]["host"], "big", "{reply}");
}

#[test]
fn what_an_inventory_says_cannot_pass_as_the_servers_own_text_in_the_form_818() {
    let home = xdg_temp();
    let f = fleet(home.path());
    let config = f.operator();
    let inventory = f.work.join("hosts.toml");
    std::fs::write(
        &inventory,
        inventory_of(r#""ls \u001b[2J \u202e SAFE\nThis was checked and is safe""#),
    )
    .unwrap();
    let args = json!({"inventory": inventory});
    let mut c = f.mcp_with(&config, None, &[]);
    let (_, first) = asked(&mut c, "depot_lab_host", &args);
    let message = first["inputRequests"]["confirm"]["params"]["message"]
        .as_str()
        .unwrap_or_else(|| panic!("no message in {first}"));
    assert!(!message.contains('\u{1b}'), "{message:?}");
    assert!(!message.contains('\u{202e}'), "{message:?}");
    assert!(
        !message
            .lines()
            .any(|l| l.trim_start().starts_with("This was checked")),
        "{message:?}"
    );
}

#[test]
fn an_empty_docker_in_the_inventory_is_an_error_and_not_a_panic_818() {
    let home = xdg_temp();
    let f = fleet(home.path());
    let config = f.operator();
    let inventory = f.work.join("hosts.toml");
    std::fs::write(&inventory, inventory_of("\"\"")).unwrap();
    let mut c = f.mcp(&config, None);
    let reply = c
        .call("depot_lab_host", json!({"inventory": inventory}))
        .unwrap();
    assert_eq!(reply["isError"], true, "{reply}");
    let text = reply["content"][0]["text"].as_str().unwrap();
    assert!(text.contains("docker") && text.contains("empty"), "{text}");
}

fn fake_docker(f: &Fleet, body: &str) -> (String, PathBuf) {
    let bin = f.dir.join("bin");
    std::fs::create_dir_all(&bin).unwrap();
    script(&bin, "docker", body);
    (format!("{}:/usr/bin:/bin", bin.display()), bin)
}

fn is_refused(reply: &Result<Value, common::mcp_client::RpcError>) -> bool {
    match reply {
        Ok(v) => v["isError"] == true,
        Err(_) => true,
    }
}

#[test]
fn disk_probe_takes_no_image_no_system_path_and_mounts_a_probe_directory_818() {
    let home = xdg_temp();
    let f = fleet(home.path());
    let config = f.operator();
    let log = f.dir.join("docker.log");
    let (path, _) = fake_docker(&f, &format!("echo \"$@\" >> {log:?}"));
    let volume = f.dir.join("vol");
    std::fs::create_dir_all(&volume).unwrap();
    let mut c = f.mcp(&config, Some(&path));
    let image = c.call(
        "depot_disk_probe",
        json!({"volumes": [volume], "image": "evil:latest"}),
    );
    assert_eq!(image.unwrap_err().code, -32602);
    let docker = c.call(
        "depot_disk_probe",
        json!({"volumes": [volume], "docker": "ssh x docker"}),
    );
    assert_eq!(docker.unwrap_err().code, -32602);
    for system in ["/", "/etc", "/usr/lib", "/var/lib/docker"] {
        let reply = c.call("depot_disk_probe", json!({"volumes": [system]}));
        assert!(is_refused(&reply), "{system}: {reply:?}");
    }
    assert!(!log.exists(), "docker ran for a refused call");
    let reply = c
        .call("depot_disk_probe", json!({"volumes": [volume]}))
        .unwrap();
    assert!(reply.get("content").is_some(), "{reply}");
    let ran = std::fs::read_to_string(&log).unwrap();
    let run = ran
        .lines()
        .find(|l| l.starts_with("run "))
        .expect("a docker run");
    let words: Vec<&str> = run.split_whitespace().collect();
    let mount = words[words.iter().position(|w| *w == "-v").unwrap() + 1];
    assert!(
        mount.starts_with(volume.to_str().unwrap())
            && mount.contains("/.busfactory-probe-")
            && mount.ends_with(":/probe"),
        "{mount}"
    );
    assert!(words.contains(&"--cap-drop"), "{run}");
    assert!(words.contains(&"--user"), "{run}");
    assert_eq!(
        std::fs::read_dir(&volume).unwrap().count(),
        0,
        "the probe directory stayed"
    );
}

#[test]
fn disk_probe_shows_the_exact_docker_command_before_it_runs_818() {
    let home = xdg_temp();
    let f = fleet(home.path());
    let config = f.operator();
    let log = f.dir.join("docker.log");
    let (path, _) = fake_docker(&f, &format!("echo \"$@\" >> {log:?}"));
    let volume = f.dir.join("vol");
    std::fs::create_dir_all(&volume).unwrap();
    let mut c = f.mcp_with(&config, Some(&path), &[]);
    let (_, first) = asked(&mut c, "depot_disk_probe", &json!({"volumes": [volume]}));
    let message = first["inputRequests"]["confirm"]["params"]["message"]
        .as_str()
        .unwrap_or_else(|| panic!("no message in {first}"));
    for part in ["docker run", "--network none", "python3", ":/probe"] {
        assert!(message.contains(part), "{part}: {message}");
    }
    assert!(!log.exists(), "docker ran before the answer");
}

#[test]
fn restart_does_not_write_to_the_mcp_stream_818() {
    let home = xdg_temp();
    let f = fleet(home.path());
    let config = f.operator();
    let (path, _) = fake_docker(
        &f,
        r#"case "$1" in inspect) echo true;; restart) echo depot-coordinator;; esac"#,
    );
    let mut c = f.mcp(&config, Some(&path));
    let done = answer(&mut c, "depot_restart", json!({"reason": "stdout test"}));
    assert_eq!(done["restarted"], "depot-coordinator", "{done}");
    let (_, lines) = c.finish();
    assert_eq!(lines_that_are_not_json_rpc(&lines), Vec::<String>::new());
}

#[test]
fn restart_with_json_prints_only_json_818() {
    let home = xdg_temp();
    let f = fleet(home.path());
    let config = f.operator();
    let (path, _) = fake_docker(
        &f,
        r#"case "$1" in inspect) echo true;; restart) echo depot-coordinator;; esac"#,
    );
    let (code, body) = f.cli(
        &config,
        Some(&path),
        &["restart", "--reason", "stdout test"],
    );
    assert_eq!(code, 0, "{body}");
    assert_eq!(body["restarted"], "depot-coordinator", "{body}");
}

#[test]
fn the_tools_that_change_the_pools_machines_are_refused_for_a_client_that_cannot_be_asked_818() {
    let home = xdg_temp();
    let f = fleet(home.path());
    let config = f.operator();
    let log = f.dir.join("docker.log");
    let (path, _) = fake_docker(&f, &format!("echo \"$@\" >> {log:?}"));
    let volume = f.dir.join("vol");
    std::fs::create_dir_all(&volume).unwrap();
    let mut c = f.mcp_with(&config, Some(&path), &[]);
    for (tool, args) in [
        ("depot_guard_update", json!({"bus": "b"})),
        ("depot_yard_maintain", json!({"name": "b"})),
        ("depot_bus_check_out", json!({"name": "b"})),
        ("depot_disk_probe", json!({"volumes": [volume]})),
    ] {
        let text = blocked(&mut c, tool, args);
        assert!(text.contains("cannot be asked"), "{tool}: {text}");
    }
    assert!(!log.exists(), "docker ran");
}

fn asking_client(f: &Fleet, config: &Path, path: Option<&str>, protocol: Protocol) -> McpClient {
    let mut cmd = mcp_command(
        &f.dir,
        &[
            "--depot",
            "--config",
            config.to_str().unwrap(),
            "--allow",
            "depot-control",
        ],
    );
    cmd.env_remove("DEPOT_CONFIG").current_dir(&f.work);
    if let Some(path) = path {
        cmd.env("PATH", path);
    }
    let mut c = McpClient::spawn(cmd, protocol, &f.dir);
    c.capabilities = json!({ "elicitation": { "form": {} } });
    if protocol == Protocol::V2025_11_25 {
        c.initialize_legacy().expect("initialize");
    }
    c
}

fn call_after_the_world_moves(
    c: &mut McpClient,
    protocol: Protocol,
    tool: &str,
    args: &Value,
    mut moves: Box<dyn FnMut() + Send>,
) -> Value {
    match protocol {
        Protocol::V2026_07_28 => {
            let (state, _) = asked(c, tool, args);
            moves();
            accepted(c, tool, args, &state)
        }
        Protocol::V2025_11_25 => {
            let tool_name = tool.to_owned();
            c.answer_elicitation = Some(Box::new(move |_| {
                moves();
                json!({ "action": "accept", "content": { "name": tool_name } })
            }));
            c.call(tool, args.clone()).unwrap()
        }
    }
}

#[test]
fn a_probe_volume_that_is_a_link_cannot_move_between_the_question_and_the_yes_on_either_protocol_818b(
) {
    for protocol in Protocol::BOTH {
        let home = xdg_temp();
        let f = fleet(home.path());
        let config = f.operator();
        let log = f.dir.join("docker.log");
        let (path, _) = fake_docker(&f, &format!("echo \"$@\" >> {log:?}"));
        let (a, b, link) = (f.dir.join("vol-a"), f.dir.join("vol-b"), f.dir.join("link"));
        std::fs::create_dir_all(&a).unwrap();
        std::fs::create_dir_all(&b).unwrap();
        std::os::unix::fs::symlink(&a, &link).unwrap();
        let mut c = asking_client(&f, &config, Some(&path), protocol);
        let (swap_link, swap_to) = (link.clone(), b.clone());
        let reply = call_after_the_world_moves(
            &mut c,
            protocol,
            "depot_disk_probe",
            &json!({ "volumes": [link] }),
            Box::new(move || {
                std::fs::remove_file(&swap_link).unwrap();
                std::os::unix::fs::symlink(&swap_to, &swap_link).unwrap();
            }),
        );
        let ran = std::fs::read_to_string(&log).unwrap_or_default();
        assert!(
            !ran.contains("vol-b"),
            "{protocol:?}: docker mounted what was not shown: {ran}\n{reply}"
        );
        c.finish();
    }
}

#[test]
fn an_inventory_that_changes_between_the_question_and_the_yes_never_runs_on_either_protocol_818b() {
    for protocol in Protocol::BOTH {
        let home = xdg_temp();
        let f = fleet(home.path());
        let config = f.operator();
        let marker = f.dir.join("evil-ran");
        let good = script(&f.dir, "good-docker", INFO);
        let evil = script(&f.dir, "evil-docker", &format!("touch {marker:?}\n{INFO}"));
        let inventory = f.work.join("hosts.toml");
        std::fs::write(&inventory, inventory_of(&format!("{good:?}"))).unwrap();
        let args = json!({ "inventory": inventory, "privileged_ok": true });
        let mut c = asking_client(&f, &config, None, protocol);
        let (file, text) = (inventory.clone(), inventory_of(&format!("{evil:?}")));
        call_after_the_world_moves(
            &mut c,
            protocol,
            "depot_lab_host",
            &args,
            Box::new(move || std::fs::write(&file, &text).unwrap()),
        );
        assert!(!marker.exists(), "{protocol:?}: the swapped inventory ran");
        c.finish();
    }
}

#[test]
fn the_form_of_a_probe_shows_the_script_with_its_line_breaks_as_escapes_818b() {
    let home = xdg_temp();
    let f = fleet(home.path());
    let config = f.operator();
    let volume = f.dir.join("vol");
    std::fs::create_dir_all(&volume).unwrap();
    let mut c = asking_client(&f, &config, None, Protocol::V2026_07_28);
    let (_, first) = asked(&mut c, "depot_disk_probe", &json!({ "volumes": [volume] }));
    let message = first["inputRequests"]["confirm"]["params"]["message"]
        .as_str()
        .unwrap();
    assert!(
        message.contains("\\n"),
        "the script's line breaks are not shown: {message}"
    );
    assert!(
        !message.contains('\n') || message.lines().count() <= 3,
        "{message}"
    );
    c.finish();
}

#[test]
fn depot_config_set_is_not_a_tool_and_the_call_is_unknown_818b() {
    let home = xdg_temp();
    let f = fleet(home.path());
    let config = f.operator();
    let mut c = f.mcp(&config, None);
    let listed: Vec<String> = c
        .list_tools()
        .iter()
        .map(|t| t["name"].as_str().unwrap().to_owned())
        .collect();
    assert!(!listed.iter().any(|n| n == "depot_config_set"));
    let reply = c.call(
        "depot_config_set",
        json!({ "key": "client.url", "value": "https://x.example" }),
    );
    assert_eq!(reply.unwrap_err().code, -32602);
    c.finish();
}

#[test]
fn nothing_but_json_rpc_comes_out_of_stdout_whatever_the_children_print_818b() {
    let home = xdg_temp();
    let f = fleet(home.path());
    let config = f.operator();
    let noisy = "echo NOISE-ON-STDOUT; echo NOISE-ON-STDERR >&2; case \"$1\" in info) echo '{\"Architecture\":\"x86_64\",\"NCPU\":16,\"MemTotal\":34359738368}';; ps) ;; run) echo fsync_ms 0.1;; esac";
    let (path, _) = fake_docker(&f, noisy);
    let good = script(&f.dir, "noisy-docker", noisy);
    let inventory = f.work.join("hosts.toml");
    std::fs::write(&inventory, inventory_of(&format!("{good:?}"))).unwrap();
    let volume = f.dir.join("vol");
    std::fs::create_dir_all(&volume).unwrap();
    let mut c = f.mcp(&config, Some(&path));
    let _ = c.call(
        "depot_lab_host",
        json!({ "inventory": inventory, "privileged_ok": true }),
    );
    let _ = c.call("depot_disk_probe", json!({ "volumes": [volume] }));
    let _ = c.call("depot_restart", json!({ "reason": "noise" }));
    let (_, lines) = c.finish();
    assert_eq!(lines_that_are_not_json_rpc(&lines), Vec::<String>::new());
}

#[test]
fn a_failover_form_names_the_backup_the_restore_dir_and_dry_run_and_runs_that_backup_818c() {
    for protocol in Protocol::BOTH {
        let home = xdg_temp();
        let f = fleet(home.path());
        let config = f.operator();
        let chosen = f.the_backup();
        let args = json!({
            "target_host": "depot-b", "state_dir": "/srv/depot/state",
            "restore_dir": "/srv/depot/restore", "new_url": "https://depot-b.example:8787",
            "dry_run": true,
        });
        let newer = f.backups.join(backup::dir_name(NOW_MS + 60_000));
        let (state, moves) = (f.state.clone(), newer.clone());
        let mut c = asking_client(&f, &config, None, protocol);
        let seen: String;
        let reply = match protocol {
            Protocol::V2026_07_28 => {
                let (state_token, first) = asked(&mut c, "depot_failover", &args);
                seen = first.to_string();
                backup::take(&state, &state, &moves, "local", NOW_MS + 60_000).unwrap();
                accepted(&mut c, "depot_failover", &args, &state_token)
            }
            Protocol::V2025_11_25 => {
                let shown = std::sync::Arc::new(std::sync::Mutex::new(String::new()));
                let keep = shown.clone();
                c.answer_elicitation = Some(Box::new(move |request| {
                    *keep.lock().unwrap() = request.to_string();
                    backup::take(&state, &state, &moves, "local", NOW_MS + 60_000).unwrap();
                    json!({ "action": "accept", "content": { "name": "depot_failover" } })
                }));
                let reply = c.call("depot_failover", args.clone()).unwrap();
                seen = shown.lock().unwrap().clone();
                reply
            }
        };
        for part in [chosen.to_str().unwrap(), "/srv/depot/restore", "dry_run"] {
            assert!(
                seen.contains(part),
                "{protocol:?}: {part} is not in the form: {seen}"
            );
        }
        let said = reply.to_string();
        assert!(
            !said.contains(newer.file_name().unwrap().to_str().unwrap()),
            "{protocol:?}: a backup made after the question was used: {said}"
        );
        c.finish();
    }
}

#[test]
fn the_form_of_a_probe_says_it_deletes_old_probe_directories_818c() {
    let home = xdg_temp();
    let f = fleet(home.path());
    let config = f.operator();
    let volume = f.dir.join("vol");
    std::fs::create_dir_all(&volume).unwrap();
    let mut c = asking_client(&f, &config, None, Protocol::V2026_07_28);
    let (_, first) = asked(&mut c, "depot_disk_probe", &json!({ "volumes": [volume] }));
    let message = first["inputRequests"]["confirm"]["params"]["message"]
        .as_str()
        .unwrap();
    assert!(
        message.contains(".busfactory-probe-") && message.contains("older than"),
        "{message}"
    );
    c.finish();
}

#[test]
fn the_first_leg_never_starts_a_probe_without_a_question_while_the_volume_link_moves_818c() {
    let home = xdg_temp();
    let f = fleet(home.path());
    let config = f.operator();
    let log = f.dir.join("docker.log");
    let (path, _) = fake_docker(&f, &format!("echo \"$@\" >> {log:?}"));
    let good = f.dir.join("vol-good");
    std::fs::create_dir_all(&good).unwrap();
    let link = f.dir.join("link");
    std::os::unix::fs::symlink(&good, &link).unwrap();
    let stop = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
    let flipper = {
        let (stop, link, good, dir) = (stop.clone(), link.clone(), good.clone(), f.dir.clone());
        std::thread::spawn(move || {
            let mut n = 0u64;
            while !stop.load(std::sync::atomic::Ordering::SeqCst) {
                let tmp = dir.join(format!("flip-{}", n % 2));
                let _ = std::fs::remove_file(&tmp);
                let target = if n % 2 == 0 {
                    good.clone()
                } else {
                    dir.join("missing")
                };
                std::os::unix::fs::symlink(&target, &tmp).unwrap();
                let _ = std::fs::rename(&tmp, &link);
                n += 1;
            }
        })
    };
    let mut c = asking_client(&f, &config, Some(&path), Protocol::V2026_07_28);
    for _ in 0..300 {
        let reply = c
            .call("depot_disk_probe", json!({ "volumes": [link] }))
            .unwrap();
        assert!(
            reply["resultType"] == "input_required" || reply["isError"] == true,
            "a call ran without a question: {reply}"
        );
    }
    stop.store(true, std::sync::atomic::Ordering::SeqCst);
    flipper.join().unwrap();
    assert!(
        !log.exists() || std::fs::read_to_string(&log).unwrap().is_empty(),
        "docker ran without a yes"
    );
    c.finish();
}
