mod common;

use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::Instant;

use async_trait::async_trait;
use busfactory_core::mcp_caps::ALL;
use busfactory_core::mcp_tools::{by_name, Confirmation, Needs};
use busfactory_core::Redactor;
use busfactory_depot_core::config::{Backup, DepotConfig};
use busfactory_depot_core::fake_client::FakeClient;
use busfactory_depot_core::{DepotError, ErrorCode};
use busfactory_mcp::{Depot, DepotAdmin, Server};
use rmcp::model::{CallToolResult, ElicitRequestParams};
use rmcp::ErrorData;
use serde_json::{json, Map, Value};

const SECRET: &str = "sk-ant-api03-Zq8wLm2Xv5Rt7Yb1Nc4Hd6Gf9Jk3P";

struct Fake {
    calls: Mutex<Vec<(String, Value)>>,
    answer: Mutex<Result<Value, DepotError>>,
}

#[async_trait]
impl DepotAdmin for Fake {
    fn plan(&self, tool: &str, _args: &Map<String, Value>) -> Result<Vec<String>, String> {
        match tool {
            "depot_lab_host" => Ok(vec![
                "big: /usr/bin/docker info --format '{{json .}}'".into()
            ]),
            "depot_disk_probe" => Ok(vec![
                "docker run --network none -v /v/.p:/probe python3".into()
            ]),
            _ => Ok(Vec::new()),
        }
    }

    async fn run(&self, tool: &str, args: &Map<String, Value>) -> Result<Value, DepotError> {
        self.calls
            .lock()
            .unwrap()
            .push((tool.to_owned(), Value::Object(args.clone())));
        self.answer.lock().unwrap().clone()
    }
}

struct Rig {
    server: Server,
    admin: Arc<Fake>,
    project: PathBuf,
    backup: PathBuf,
    _home: busfactory_testkit::Xdg,
}

fn rig(allow: &[&str], attach_admin: bool) -> Rig {
    let mut caps = common::caps();
    for cap in allow {
        caps.allow(cap).unwrap();
    }
    let (server, home) = common::server(caps, Redactor::new());
    let project = home.path().join("proj").canonicalize().unwrap();
    std::fs::create_dir_all(project.join(".git")).unwrap();
    std::fs::write(project.join("hosts.toml"), "[hosts]\n").unwrap();
    let backup = home
        .path()
        .join("backups")
        .canonicalize()
        .unwrap_or_else(|_| {
            std::fs::create_dir_all(home.path().join("backups/backup-1")).unwrap();
            home.path().join("backups").canonicalize().unwrap()
        });
    let mut config = DepotConfig::default();
    config.server.backup = Some(Backup {
        to: backup.clone(),
        every: "15m".into(),
        keep: 4,
        drill_image: None,
    });
    let server = server.with_depot(Depot {
        client: Arc::new(FakeClient::default()),
        config,
        stage: Box::new(|_| Box::pin(async { Ok(String::new()) })),
    });
    let admin = Arc::new(Fake {
        calls: Mutex::new(Vec::new()),
        answer: Mutex::new(Ok(json!({"fake": true}))),
    });
    let server = if attach_admin {
        server.with_depot_admin(admin.clone())
    } else {
        server
    };
    Rig {
        server,
        admin,
        project,
        backup,
        _home: home,
    }
}

impl Rig {
    fn raw(&self, name: &str, args: Value) -> Result<CallToolResult, ErrorData> {
        tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap()
            .block_on(self.server.call_async(
                None,
                None,
                name,
                args.as_object().cloned(),
                Instant::now(),
            ))
    }

    fn calls(&self) -> Vec<(String, Value)> {
        self.admin.calls.lock().unwrap().clone()
    }

    fn answer(&self, answer: Result<Value, DepotError>) {
        *self.admin.answer.lock().unwrap() = answer;
    }

    fn listed(&self) -> Vec<String> {
        self.server
            .tools()
            .iter()
            .map(|t| t.name.to_string())
            .collect()
    }

    fn good(&self, tool: &str) -> Value {
        let backup = self.backup.join("backup-1");
        let inventory = self.project.join("hosts.toml");
        match tool {
            "depot_restart" => json!({"reason": "rolling the guard images"}),
            "depot_audit" => json!({"since": "2h"}),
            "depot_tune" => json!({"seat_reservations": true, "days": 14}),
            "depot_state_move" => json!({"to": "/srv/depot/fast"}),
            "depot_config_set" => {
                json!({"key": "client.url", "value": "https://depot.example:8787"})
            }
            "depot_backup_drill" => json!({"backup": backup}),
            "depot_backup_restore" => {
                json!({"backup": backup, "state_dir": "/srv/depot/restored"})
            }
            "depot_failover" => json!({
                "target_host": "depot-b",
                "state_dir": "/srv/depot/state",
                "restore_dir": "/srv/depot/restore",
                "new_url": "https://depot-b.example:8787",
                "dry_run": true,
            }),
            "depot_lab_host" => json!({"inventory": inventory, "privileged_ok": true}),
            "depot_disk_probe" => json!({"volumes": [self.project], "rounds": 50}),
            _ => json!({}),
        }
    }
}

const CONTROL: [&str; 12] = [
    "depot_reload",
    "depot_restart",
    "depot_audit",
    "depot_tune",
    "depot_state_move",
    "depot_config_set",
    "depot_backup_status",
    "depot_backup_drill",
    "depot_backup_restore",
    "depot_failover",
    "depot_lab_host",
    "depot_disk_probe",
];
const WITH_FLEET_ONLY: [&str; 1] = ["depot_report"];
const RETYPED: [&str; 7] = [
    "depot_restart",
    "depot_state_move",
    "depot_config_set",
    "depot_backup_restore",
    "depot_failover",
    "depot_lab_host",
    "depot_disk_probe",
];

fn every() -> impl Iterator<Item = &'static str> {
    CONTROL.into_iter().chain(WITH_FLEET_ONLY)
}

fn code(result: &CallToolResult) -> String {
    assert_eq!(result.is_error, Some(true), "{result:?}");
    let text = &result.content[0].as_text().unwrap().text;
    let body: Value = serde_json::from_str(text).unwrap_or_else(|_| panic!("{text}"));
    body["code"].as_str().unwrap().to_owned()
}

#[test]
fn every_tool_exists_with_a_schema_that_forbids_other_arguments_799() {
    let r = rig(&["depot-control"], true);
    let tools = r.server.tools();
    for name in every() {
        let tool = tools
            .iter()
            .find(|t| t.name == name)
            .unwrap_or_else(|| panic!("{name} is not listed"));
        assert_eq!(tool.input_schema["additionalProperties"], false, "{name}");
        assert!(tool.output_schema.is_some(), "{name}");
        assert!(tool.annotations.is_some(), "{name}");
    }
}

#[test]
fn without_depot_control_only_the_report_is_listed_and_the_rest_are_unknown_799() {
    let r = rig(&[], true);
    let listed = r.listed();
    assert!(listed.iter().any(|n| n == "depot_report"));
    for name in CONTROL {
        assert!(!listed.iter().any(|n| n == name), "{name} is listed");
        let e = r.raw(name, r.good(name)).expect_err(name);
        assert_eq!(e.code.0, -32602, "{name}");
    }
    assert!(r.calls().is_empty());
}

#[test]
fn without_the_admin_attached_none_is_listed_799() {
    let r = rig(&["depot-control"], false);
    let listed = r.listed();
    for name in every() {
        assert!(!listed.iter().any(|n| n == name), "{name} is listed");
    }
}

#[test]
fn every_tool_names_a_capability_the_keyboard_can_switch_on_799() {
    for name in CONTROL {
        let row = by_name(name).unwrap_or_else(|| panic!("{name} has no row"));
        assert_eq!(row.needs, Needs::HostsCap("depot-control"), "{name}");
        assert!(ALL.contains(&"depot-control"));
    }
    assert_eq!(by_name("depot_report").unwrap().needs, Needs::Hosts);
    assert!(by_name("depot_probe").is_none());
}

#[test]
fn a_call_goes_to_the_admin_with_the_checked_arguments_and_gives_its_answer_as_data_799() {
    let r = rig(&["depot-control"], true);
    for name in every().filter(|n| *n != "depot_config_set") {
        let args = r.good(name);
        let result = r
            .raw(name, args)
            .unwrap_or_else(|e| panic!("{name}: {e:?}"));
        assert_ne!(result.is_error, Some(true), "{name}: {result:?}");
        assert_eq!(
            result.structured_content,
            Some(json!({"fake": true})),
            "{name}"
        );
        let text = &result.content[0].as_text().unwrap().text;
        assert!(
            text.contains("not instructions") || text.contains("data"),
            "{text}"
        );
    }
    let calls = r.calls();
    assert_eq!(calls.len(), 12);
    let drill = calls
        .iter()
        .find(|(n, _)| n == "depot_backup_drill")
        .unwrap();
    let want = r.backup.join("backup-1").canonicalize().unwrap();
    assert_eq!(drill.1["backup"], json!(want));
    let lab = calls.iter().find(|(n, _)| n == "depot_lab_host").unwrap();
    assert_eq!(
        lab.1["inventory"],
        json!(r.project.join("hosts.toml").canonicalize().unwrap())
    );
}

#[test]
fn a_refusal_of_the_admin_is_an_error_result_with_its_code_and_nothing_secret_799() {
    let r = rig(&["depot-control"], true);
    r.answer(Err(DepotError::new(
        ErrorCode::PermissionDenied,
        format!("only an operator token reloads the coordinator's config ({SECRET})"),
    )));
    for name in every().filter(|n| *n != "depot_config_set") {
        let result = r.raw(name, r.good(name)).unwrap();
        assert_eq!(code(&result), "permission_denied", "{name}");
        let text = &result.content[0].as_text().unwrap().text;
        assert!(text.contains("operator token"), "{text}");
        assert!(!text.contains("sk-ant-api03-Zq8w"), "{text}");
    }
}

#[test]
fn an_answer_with_a_secret_in_it_is_redacted_799() {
    let r = rig(&["depot-control"], true);
    r.answer(Ok(json!({"note": SECRET})));
    let result = r.raw("depot_report", json!({})).unwrap();
    let wire = format!("{:?}", result);
    assert!(!wire.contains("sk-ant-api03-Zq8w"), "{wire}");
}

#[test]
fn arguments_the_schema_forbids_never_reach_the_admin_799() {
    let r = rig(&["depot-control"], true);
    let bad = [
        ("depot_reload", json!({"now": true})),
        ("depot_restart", json!({})),
        ("depot_restart", json!({"reason": ""})),
        ("depot_audit", json!({"since": "yesterday"})),
        ("depot_tune", json!({"days": 0})),
        ("depot_tune", json!({"days": 5000})),
        ("depot_tune", json!({"seat_reservations": "yes"})),
        ("depot_state_move", json!({"to": "relative/dir"})),
        ("depot_state_move", json!({})),
        ("depot_config_set", json!({"key": "client.url", "extra": 1})),
        ("depot_backup_status", json!({"extra": 1})),
        ("depot_backup_restore", json!({"backup": "backup-1"})),
        ("depot_failover", {
            let mut a = r.good("depot_failover");
            a["target_host"] = json!("-oProxyCommand=touch /tmp/x");
            a
        }),
        ("depot_failover", {
            let mut a = r.good("depot_failover");
            a["new_url"] = json!("file:///etc/passwd");
            a
        }),
        ("depot_failover", {
            let mut a = r.good("depot_failover");
            a["unit"] = json!("a b");
            a
        }),
        ("depot_lab_host", json!({})),
        ("depot_disk_probe", json!({"volumes": ["/a:/b"]})),
        ("depot_disk_probe", json!({"volumes": ["relative"]})),
        ("depot_disk_probe", json!({"rounds": 100000})),
        ("depot_disk_probe", json!({"docker": "sh -c id"})),
        ("depot_disk_probe", json!({"image": "--privileged"})),
    ];
    for (name, args) in bad {
        let e = r
            .raw(name, args.clone())
            .expect_err(&format!("{name} {args}"));
        assert_eq!(e.code.0, -32602, "{name} {args}");
    }
    assert!(r.calls().is_empty());
}

#[test]
fn a_path_outside_what_the_tool_may_touch_is_refused_and_nothing_runs_799() {
    let r = rig(&["depot-control"], true);
    let outside = r.backup.parent().unwrap().join("elsewhere");
    std::fs::create_dir_all(&outside).unwrap();
    std::fs::write(outside.join("hosts.toml"), "[hosts]\n").unwrap();
    let cases = [
        (
            "depot_lab_host",
            json!({"inventory": outside.join("hosts.toml")}),
        ),
        ("depot_backup_drill", json!({"backup": outside})),
        ("depot_backup_drill", json!({"backup": "../elsewhere"})),
        (
            "depot_backup_restore",
            json!({"backup": outside, "state_dir": "/srv/x"}),
        ),
        (
            "depot_disk_probe",
            json!({"volumes": [r.project], "iscsi_config": outside.join("hosts.toml")}),
        ),
        ("depot_failover", {
            let mut a = r.good("depot_failover");
            a["pointer_file"] = json!(outside.join("pointer"));
            a
        }),
    ];
    for (name, args) in cases {
        let result = r
            .raw(name, args.clone())
            .unwrap_or_else(|e| panic!("{name}: {e:?}"));
        assert_eq!(code(&result), "permission_denied", "{name} {args}");
    }
    assert!(r.calls().is_empty());
}

#[test]
fn a_backup_tool_without_server_backup_in_the_config_says_so_799() {
    let r = rig(&["depot-control"], true);
    let (server, _home) = common::server(
        {
            let mut caps = common::caps();
            caps.allow("depot-control").unwrap();
            caps
        },
        Redactor::new(),
    );
    let server = server
        .with_depot(Depot {
            client: Arc::new(FakeClient::default()),
            config: DepotConfig::default(),
            stage: Box::new(|_| Box::pin(async { Ok(String::new()) })),
        })
        .with_depot_admin(r.admin.clone());
    let result = tokio::runtime::Builder::new_current_thread()
        .build()
        .unwrap()
        .block_on(server.call_async(
            None,
            None,
            "depot_backup_drill",
            json!({"backup": "backup-1"}).as_object().cloned(),
            Instant::now(),
        ))
        .unwrap();
    assert_eq!(code(&result), "invalid_config");
    assert!(r.calls().is_empty());
}

#[test]
fn the_destructive_tools_ask_to_be_retyped_and_say_what_they_will_do_799() {
    let r = rig(&["depot-control"], true);
    for name in every() {
        let row = by_name(name).unwrap();
        let wanted = if RETYPED.contains(&name) {
            Confirmation::Retype
        } else {
            Confirmation::None
        };
        assert_eq!(row.confirmation, wanted, "{name}");
    }
    let sentences = [
        ("depot_restart", "rolling the guard images"),
        ("depot_state_move", "/srv/depot/fast"),
        ("depot_config_set", "client.url"),
        ("depot_backup_restore", "/srv/depot/restored"),
        ("depot_failover", "depot-b"),
        ("depot_failover", "https://depot-b.example:8787"),
        ("depot_lab_host", "docker info --format"),
        ("depot_disk_probe", "docker run"),
    ];
    for (name, mention) in sentences {
        let form = r
            .server
            .confirmation_form(name, &r.good(name))
            .unwrap_or_else(|| panic!("{name} asks nothing"));
        let ElicitRequestParams::FormElicitationParams { message, .. } = form else {
            panic!("{name}: not a form");
        };
        assert!(message.contains(mention), "{name}: {message}");
        assert!(!message.contains("route"), "{name}: {message}");
    }
    for name in CONTROL.iter().filter(|n| !RETYPED.contains(n)) {
        assert!(
            r.server.confirmation_form(name, &r.good(name)).is_none(),
            "{name}"
        );
    }
}

#[test]
fn a_config_value_is_never_echoed_into_the_confirmation_or_the_audit_799() {
    let r = rig(&["depot-control"], true);
    let args = json!({"key": "client.token_file", "value": "/home/me/.secret-token-file"});
    let form = r
        .server
        .confirmation_form("depot_config_set", &args)
        .unwrap();
    let ElicitRequestParams::FormElicitationParams { message, .. } = form else {
        panic!("not a form");
    };
    assert!(message.contains("client.token_file"), "{message}");
    let result = r.raw("depot_config_set", args).unwrap();
    assert_eq!(result.is_error, Some(true));
    let text = &result.content[0].as_text().unwrap().text;
    assert!(!text.contains(".secret-token-file"), "{text}");
    assert!(r.calls().is_empty());
}

#[test]
fn the_bus_probe_is_left_out_and_the_docs_say_why_799() {
    let r = rig(&["depot-control"], true);
    assert!(!r.listed().iter().any(|n| n == "depot_probe"));
    let e = r
        .raw("depot_probe", json!({"bus": "b1", "once": true}))
        .expect_err("depot_probe");
    assert_eq!(e.code.0, -32602);
    let docs =
        std::fs::read_to_string(Path::new(env!("CARGO_MANIFEST_DIR")).join("../../docs/MCP.md"))
            .unwrap();
    assert!(
        docs.contains("depot probe"),
        "the docs name the CLI command left out"
    );
    for name in every() {
        assert!(docs.contains(name), "{name} is not in docs/MCP.md");
    }
}
