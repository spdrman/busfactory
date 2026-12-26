mod common;

use std::path::Path;
use std::sync::{Arc, Mutex};
use std::time::Instant;

use async_trait::async_trait;
use busfactory_core::mcp_caps::{client_can, ALL};
use busfactory_core::mcp_tools::{by_name, Confirmation, Needs};
use busfactory_core::{AccountName, Redactor};
use busfactory_depot_core::api::{CacheCopy, CacheKeyInfo, CacheStatus};
use busfactory_depot_core::client::DepotClient;
use busfactory_depot_core::config::{DepotConfig, Role};
use busfactory_depot_core::fake_client::FakeClient;
use busfactory_depot_core::luggage::LuggageManifest;
use busfactory_depot_core::{DepotError, ErrorCode};
use busfactory_mcp::{Caps, ConfirmConfig, Depot, Fleet, GuardPlan, Server};
use rmcp::model::CallToolResult;
use rmcp::ErrorData;
use serde_json::{json, Value};

const CHANGING: [&str; 6] = [
    "depot_yard_maintain",
    "depot_bus_check_in",
    "depot_bus_check_out",
    "depot_bus_role",
    "depot_guard_update",
    "depot_cache_drop",
];
const READING: [&str; 1] = ["depot_cache_status"];
const ASKING: [&str; 4] = [
    "depot_yard_maintain",
    "depot_bus_check_out",
    "depot_guard_update",
    "depot_cache_drop",
];
const SECRET: &str = "operator-credential-9f8e7d6c5b";

#[derive(Default)]
struct Roster {
    calls: Mutex<Vec<String>>,
    changed: Mutex<u32>,
    refusing: Mutex<Option<DepotError>>,
    default_image: Mutex<Option<String>>,
    no_default: Mutex<bool>,
    resolves: Mutex<u32>,
}

impl Roster {
    fn answer(&self, call: String, body: Value) -> Result<Value, DepotError> {
        self.calls.lock().unwrap().push(call);
        if let Some(e) = self.refusing.lock().unwrap().clone() {
            return Err(e);
        }
        *self.changed.lock().unwrap() += 1;
        Ok(body)
    }

    fn refuse(&self, code: ErrorCode, message: &str) {
        *self.refusing.lock().unwrap() = Some(DepotError::new(code, message));
    }

    fn calls(&self) -> Vec<String> {
        self.calls.lock().unwrap().clone()
    }

    fn changed(&self) -> u32 {
        *self.changed.lock().unwrap()
    }
}

#[async_trait]
impl Fleet for Roster {
    async fn bus_standing(
        &self,
        name: &str,
        standing: &str,
        why: &str,
        now: bool,
    ) -> Result<Value, DepotError> {
        self.answer(
            format!("standing {name} {standing} {why:?} now={now}"),
            json!({ "bus": name, "standing": standing, "why": why, "dropped_from_expected": false, "riding": 2 }),
        )
    }

    async fn bus_role(
        &self,
        name: &str,
        role: Role,
        why: &str,
        lease: Option<&str>,
    ) -> Result<Value, DepotError> {
        self.answer(
            format!("role {name} {} {why:?} lease={lease:?}", json!(role)),
            json!({ "bus": name, "role": role, "why": why }),
        )
    }

    async fn guard_resolve(
        &self,
        bus: &str,
        image: Option<&str>,
        gpu: Option<(&str, u32)>,
    ) -> Result<GuardPlan, DepotError> {
        *self.resolves.lock().unwrap() += 1;
        let image = match image {
            Some(image) => image.to_owned(),
            None if *self.no_default.lock().unwrap() => {
                return Err(DepotError::new(
                    ErrorCode::InvalidArgument,
                    "no guard image for this bus",
                ))
            }
            None => self
                .default_image
                .lock()
                .unwrap()
                .clone()
                .unwrap_or_else(|| "default-guard".to_owned()),
        };
        let cards = gpu
            .map(|(g, n)| format!(" --gpu {g} {n}"))
            .unwrap_or_default();
        Ok(GuardPlan {
            image: image.clone(),
            command: format!("update {bus} --image {image}{cards}"),
            service: format!("depot-guard-{bus}"),
            found: true,
        })
    }

    async fn guard_apply(&self, bus: &str, plan: &GuardPlan) -> Result<Value, DepotError> {
        self.answer(
            format!("guard {bus} {}", plan.command),
            json!({ "bus": bus, "service": plan.service, "image": plan.image, "paused": false }),
        )
    }
}

struct Rig {
    server: Server,
    fleet: Arc<FakeClient>,
    roster: Arc<Roster>,
    home: busfactory_testkit::Xdg,
}

fn rig_with(allow: &[&str], redactor: Redactor, attach: bool) -> Rig {
    build(allow, redactor, attach, true)
}

fn rig_with_quiet(allow: &[&str], redactor: Redactor, attach: bool) -> Rig {
    build(allow, redactor, attach, false)
}

fn build(allow: &[&str], redactor: Redactor, attach: bool, elicit: bool) -> Rig {
    let mut caps = common::caps();
    for cap in allow {
        caps.allow(cap).unwrap();
    }
    let (server, home) = common::server(caps, redactor);
    let fleet = Arc::new(FakeClient::default());
    fleet.set_buses(vec![busfactory_depot_core::bus::BusInfo {
        id: "n1".into(),
        hostname: "mars".into(),
        platform: Default::default(),
        eligible: true,
        ineligible_reasons: Vec::new(),
        availability: busfactory_depot_core::bus::Availability::Ready,
        total: Default::default(),
        reserved: None,
        observed_at_ms: 0,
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
    }]);
    let staging = fleet.clone();
    let roster = Arc::new(Roster::default());
    let mut server = server.with_depot(Depot {
        client: fleet.clone(),
        config: DepotConfig::default(),
        stage: Box::new(move |_root| {
            let fleet = staging.clone();
            Box::pin(async move {
                fleet
                    .stage(&LuggageManifest::new(Vec::new()), Path::new("unused"))
                    .await
                    .map(|s| s.digest)
            })
        }),
    });
    if attach {
        server = server.with_fleet(roster.clone());
    }
    let server = server.with_confirm(ConfirmConfig {
        elicit,
        ..ConfirmConfig::default()
    });
    Rig {
        server,
        fleet,
        roster,
        home,
    }
}

fn rig() -> Rig {
    rig_with(&["depot-control"], Redactor::new(), true)
}

fn rig_quiet() -> Rig {
    rig_with_quiet(&["depot-control"], Redactor::new(), true)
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

    fn ok(&self, name: &str, args: Value) -> Value {
        let r = self.raw(name, args).unwrap();
        assert_ne!(r.is_error, Some(true), "{name}: {r:?}");
        r.structured_content.expect("structured content")
    }

    fn refused(&self, name: &str, args: Value) -> Value {
        let r = self.raw(name, args).unwrap();
        assert_eq!(r.is_error, Some(true), "{name}: {r:?}");
        let text = r.content[0].as_text().unwrap().text.clone();
        serde_json::from_str(&text).unwrap_or_else(|_| panic!("{name}: {text}"))
    }

    fn invalid(&self, name: &str, args: Value) {
        let e = self.raw(name, args.clone()).expect_err(name);
        assert_eq!(e.code.0, -32602, "{name} {args}: {e:?}");
    }

    fn listed(&self) -> Vec<String> {
        self.server
            .tools()
            .iter()
            .map(|t| t.name.to_string())
            .filter(|n| n.starts_with("depot_"))
            .collect()
    }
}

fn key(name: &str, pr: Option<u64>) -> CacheKeyInfo {
    CacheKeyInfo {
        principal: "local".into(),
        key: name.into(),
        platform: "amd64".into(),
        pr,
        repo: pr.map(|_| "acme/widgets".into()),
        state: "clean".into(),
        generation: 2,
        last_used_ms: 5,
        busy: false,
        destroy_started_ms: None,
        copies: vec![CacheCopy {
            bus: "mars".into(),
            volume: format!("depot-keep-{name}"),
            bytes: 9,
            doomed: false,
            last_used_ms: 5,
        }],
    }
}

fn status() -> CacheStatus {
    CacheStatus {
        keys: vec![key("pr-42", Some(42)), key("main", None)],
        leftovers: Vec::new(),
        over_budget: Vec::new(),
        idle_days: 7,
        max_bytes_per_bus: 100,
        engine_buses: None,
    }
}

#[test]
fn the_seven_tools_are_listed_with_depot_control_and_only_the_read_is_without_it_799() {
    let on = rig_quiet();
    let names = on.listed();
    for tool in CHANGING.iter().chain(&READING) {
        assert!(names.iter().any(|n| n == tool), "{tool} in {names:?}");
    }
    let off = rig_with_quiet(&[], Redactor::new(), true);
    let names = off.listed();
    for tool in CHANGING {
        assert!(!names.iter().any(|n| n == tool), "{tool} must be hidden");
        off.invalid(
            tool,
            json!({ "name": "MARS", "bus": "MARS", "key": "k", "role": "bus" }),
        );
    }
    for tool in READING {
        assert!(names.iter().any(|n| n == tool), "{tool}");
    }
    assert_eq!(off.roster.calls(), Vec::<String>::new());
}

#[test]
fn nothing_is_listed_or_answered_without_a_fleet_799() {
    let (plain, _home) = common::server(common::caps(), Redactor::new());
    for tool in CHANGING.iter().chain(&READING) {
        assert!(!plain.tools().iter().any(|t| t.name == *tool), "{tool}");
        let e = plain.call(None, tool, None, Instant::now()).unwrap_err();
        assert_eq!(e.code.0, -32602, "{tool}");
    }
}

#[test]
fn every_tool_names_a_capability_in_all_that_the_keyboard_can_switch_on_799() {
    for tool in CHANGING {
        let row = by_name(tool).unwrap_or_else(|| panic!("{tool} has no row"));
        assert_eq!(row.needs, Needs::DepotCap("depot-control"), "{tool}");
        assert!(ALL.contains(&"depot-control"));
    }
    for tool in READING {
        assert_eq!(by_name(tool).unwrap().needs, Needs::Depot, "{tool}");
    }
    assert!(!client_can("depot-control"));
    let mut caps = Caps::default();
    caps.allow("depot-control").unwrap();
    assert!(caps.on("depot-control"));
}

#[test]
fn the_tools_that_change_things_say_so_in_their_annotations_and_take_no_other_arguments_799() {
    let r = rig_quiet();
    let tools = r.server.tools();
    for name in CHANGING {
        let t = tools.iter().find(|t| t.name == name).unwrap();
        assert_eq!(t.input_schema["additionalProperties"], false, "{name}");
        assert!(t.output_schema.is_some(), "{name}");
        assert_eq!(
            t.annotations.as_ref().unwrap().read_only_hint,
            Some(false),
            "{name}"
        );
    }
    let t = tools
        .iter()
        .find(|t| t.name == "depot_cache_status")
        .unwrap();
    assert_eq!(t.annotations.as_ref().unwrap().read_only_hint, Some(true));
    for name in [
        "depot_yard_maintain",
        "depot_cache_drop",
        "depot_bus_check_out",
    ] {
        let t = tools.iter().find(|t| t.name == name).unwrap();
        assert_eq!(
            t.annotations.as_ref().unwrap().destructive_hint,
            Some(true),
            "{name}"
        );
    }
}

#[test]
fn yard_maintain_drains_by_default_and_stops_the_riders_only_with_now_799() {
    let r = rig_quiet();
    let drained = r.ok(
        "depot_yard_maintain",
        json!({ "name": "MARS", "why": "disk swap" }),
    );
    assert_eq!(
        drained,
        json!({ "bus": "MARS", "standing": "maintenance", "why": "disk swap", "dropped_from_expected": false, "riding": 2 })
    );
    r.ok(
        "depot_yard_maintain",
        json!({ "name": "MARS", "now": true }),
    );
    assert_eq!(
        r.roster.calls(),
        [
            "standing MARS maintenance \"disk swap\" now=false",
            "standing MARS maintenance \"via MCP\" now=true",
        ]
    );
    r.invalid(
        "depot_yard_maintain",
        json!({ "name": "MARS", "now": "yes" }),
    );
    r.invalid("depot_yard_maintain", json!({}));
    r.invalid(
        "depot_yard_maintain",
        json!({ "name": "MARS", "force": true }),
    );
    r.invalid("depot_yard_maintain", json!({ "name": "" }));
    assert_eq!(r.roster.calls().len(), 2);
}

#[test]
fn check_in_and_check_out_pass_the_bus_and_the_reason_on_799() {
    let r = rig_quiet();
    let back = r.ok(
        "depot_bus_check_in",
        json!({ "name": "HIGARA", "why": "repaired" }),
    );
    assert_eq!(back["standing"], "in");
    assert_eq!(back["bus"], "HIGARA");
    let gone = r.ok("depot_bus_check_out", json!({ "name": "HIGARA" }));
    assert_eq!(gone["standing"], "out");
    assert_eq!(
        r.roster.calls(),
        [
            "standing HIGARA in \"repaired\" now=false",
            "standing HIGARA out \"via MCP\" now=false",
        ]
    );
    r.invalid(
        "depot_bus_check_in",
        json!({ "name": "HIGARA", "now": true }),
    );
    r.invalid("depot_bus_check_out", json!({}));
}

#[test]
fn role_takes_control_or_bus_and_an_optional_lease_799() {
    let r = rig_quiet();
    let held = r.ok(
        "depot_bus_role",
        json!({ "name": "HIGARA", "role": "control", "why": "registry", "for": "2h" }),
    );
    assert_eq!(
        held,
        json!({ "bus": "HIGARA", "role": "control", "why": "registry" })
    );
    r.ok("depot_bus_role", json!({ "name": "HIGARA", "role": "bus" }));
    assert_eq!(
        r.roster.calls(),
        [
            "role HIGARA \"control\" \"registry\" lease=Some(\"2h\")",
            "role HIGARA \"bus\" \"via MCP\" lease=None",
        ]
    );
    r.invalid(
        "depot_bus_role",
        json!({ "name": "HIGARA", "role": "boss" }),
    );
    r.invalid("depot_bus_role", json!({ "name": "HIGARA" }));
    assert_eq!(
        r.refused(
            "depot_bus_role",
            json!({ "name": "HIGARA", "role": "bus", "for": "soon" })
        )["code"],
        "invalid_argument"
    );
    assert_eq!(r.roster.calls().len(), 2);
}

#[test]
fn guard_update_passes_the_image_and_the_card_probe_799() {
    let r = rig_quiet();
    let plain = r.ok("depot_guard_update", json!({ "bus": "mars" }));
    assert_eq!(plain["service"], "depot-guard-mars");
    let cards = r.ok(
        "depot_guard_update",
        json!({ "bus": "mars", "image": "reg/guard@sha256:aa", "gpu_image": "reg/smi@sha256:bb", "gpu_expect": 2 }),
    );
    assert_eq!(cards["image"], "reg/guard@sha256:aa");
    assert_eq!(
        r.roster.calls(),
        [
            "guard mars update mars --image default-guard",
            "guard mars update mars --image reg/guard@sha256:aa --gpu reg/smi@sha256:bb 2",
        ]
    );
    r.invalid(
        "depot_guard_update",
        json!({ "bus": "mars", "gpu_expect": 2 }),
    );
    r.invalid("depot_guard_update", json!({}));
}

#[test]
fn cache_status_is_the_cli_json_for_one_key_and_a_missing_key_is_not_found_799() {
    let r = rig_with_quiet(&[], Redactor::new(), true);
    r.fleet.set_cache(status());
    let one = r.ok("depot_cache_status", json!({ "key": "pr-42" }));
    let cli = status().only("pr-42").unwrap();
    assert_eq!(one, json!(cli));
    assert_eq!(one["keys"].as_array().unwrap().len(), 1);
    let missing = r.refused("depot_cache_status", json!({ "key": "nope" }));
    assert_eq!(missing["code"], "not_found");
    assert_eq!(
        missing["message"],
        "no cache key nope; nothing is held for it"
    );
    r.invalid("depot_cache_status", json!({}));
    r.invalid("depot_cache_status", json!({ "key": 5 }));
}

#[test]
fn cache_drop_sends_what_the_cli_sends_and_returns_its_json_799() {
    let r = rig_quiet();
    r.fleet.set_cache(status());
    let done = r.ok(
        "depot_cache_drop",
        json!({ "key": "pr-42", "reason": "pr merged" }),
    );
    assert_eq!(done["keys"], json!(["pr-42"]));
    let by_pr = r.ok(
        "depot_cache_drop",
        json!({ "pr": 42, "repo": "acme/widgets" }),
    );
    assert!(by_pr["volumes"].is_number());
    let dropped = r.fleet.dropped();
    assert_eq!(dropped.len(), 2);
    assert_eq!(dropped[0].key.as_deref(), Some("pr-42"));
    assert_eq!(dropped[0].reason.as_deref(), Some("pr merged"));
    assert_eq!(dropped[1].pr, Some(42));
    assert_eq!(dropped[1].repo.as_deref(), Some("acme/widgets"));
    assert_eq!(dropped[1].reason.as_deref(), Some("via MCP"));
    r.ok(
        "depot_cache_drop",
        json!({ "key": "main", "forget_bus": "mars" }),
    );
    assert_eq!(r.fleet.dropped()[2].forget_bus.as_deref(), Some("mars"));
    r.invalid("depot_cache_drop", json!({}));
    r.invalid("depot_cache_drop", json!({ "reason": "why not" }));
    r.invalid("depot_cache_drop", json!({ "pr": 0 }));
    r.invalid("depot_cache_drop", json!({ "key": "k", "all": true }));
    assert_eq!(r.fleet.dropped().len(), 3);
}

#[test]
fn a_refusal_for_a_missing_operator_token_changes_nothing_799() {
    let r = rig_quiet();
    r.fleet.set_cache(status());
    r.roster.refuse(
        ErrorCode::PermissionDenied,
        "only an operator token changes a bus",
    );
    r.fleet.refuse("cache_drop", ErrorCode::PermissionDenied);
    let calls = [
        (
            "depot_yard_maintain",
            json!({ "name": "MARS", "now": true }),
        ),
        ("depot_bus_check_in", json!({ "name": "MARS" })),
        ("depot_bus_check_out", json!({ "name": "MARS" })),
        (
            "depot_bus_role",
            json!({ "name": "MARS", "role": "control", "for": "1h" }),
        ),
        ("depot_guard_update", json!({ "bus": "mars" })),
        ("depot_cache_drop", json!({ "key": "pr-42" })),
    ];
    for (tool, args) in calls {
        let e = r.refused(tool, args);
        assert_eq!(e["code"], "permission_denied", "{tool}: {e}");
        assert!(e["message"].as_str().unwrap().len() > 10, "{tool}: {e}");
    }
    assert_eq!(r.roster.changed(), 0);
    assert_eq!(r.fleet.dropped().len(), 0);
}

#[test]
fn a_fleet_that_is_not_attached_refuses_clearly_and_changes_nothing_799() {
    let r = rig_with_quiet(&["depot-control"], Redactor::new(), false);
    for (tool, args) in [
        ("depot_yard_maintain", json!({ "name": "MARS" })),
        ("depot_bus_role", json!({ "name": "MARS", "role": "bus" })),
        ("depot_guard_update", json!({ "bus": "mars" })),
    ] {
        let e = r.refused(tool, args);
        assert_eq!(e["code"], "not_implemented", "{tool}: {e}");
    }
    assert_eq!(r.roster.calls().len(), 0);
}

#[test]
fn nothing_secret_reaches_a_result_an_error_or_the_audit_799() {
    let redactor = Redactor::new();
    redactor.register(&AccountName("operator".into()), SECRET);
    let mut r = rig_with_quiet(&["depot-control"], redactor, true);
    r.home.forbid(SECRET);
    r.roster.refuse(
        ErrorCode::PermissionDenied,
        &format!("the token {SECRET} may not change a bus"),
    );
    let e = r.refused(
        "depot_yard_maintain",
        json!({ "name": "MARS", "why": format!("with {SECRET}") }),
    );
    assert!(!e.to_string().contains(SECRET), "{e}");
    let text = common::audit_lines(&r.home)
        .iter()
        .map(ToString::to_string)
        .collect::<String>();
    assert!(!text.contains(SECRET), "{text}");
    assert!(text.contains("depot_yard_maintain"));
}

#[test]
fn the_tools_that_destroy_ask_first_and_say_what_they_will_do_799() {
    let r = rig();
    for (tool, args, words) in [
        (
            "depot_yard_maintain",
            json!({ "name": "MARS", "now": true }),
            ["MARS", "stop"],
        ),
        (
            "depot_yard_maintain",
            json!({ "name": "MARS" }),
            ["MARS", "drain"],
        ),
        (
            "depot_bus_check_out",
            json!({ "name": "MARS" }),
            ["MARS", "out of the fleet"],
        ),
        (
            "depot_guard_update",
            json!({ "bus": "MARS" }),
            ["MARS", "guard"],
        ),
        (
            "depot_cache_drop",
            json!({ "key": "pr-42" }),
            ["pr-42", "every bus"],
        ),
        (
            "depot_cache_drop",
            json!({ "key": "pr-42", "forget_bus": "mars" }),
            ["mars", "without asking"],
        ),
    ] {
        let form = runtime()
            .block_on(r.server.confirmation_form_async(tool, &args))
            .unwrap_or_else(|| panic!("{tool} asks"));
        let text = serde_json::to_string(&form).unwrap();
        for word in words {
            assert!(text.contains(word), "{tool} {args}: {word} in {text}");
        }
        assert_eq!(
            by_name(tool).unwrap().confirmation,
            Confirmation::Retype,
            "{tool}"
        );
    }
    for tool in ASKING {
        assert_eq!(by_name(tool).unwrap().confirmation, Confirmation::Retype);
    }
    for (tool, args) in [
        ("depot_bus_check_in", json!({ "name": "MARS" })),
        ("depot_bus_role", json!({ "name": "MARS", "role": "bus" })),
        ("depot_cache_status", json!({ "key": "k" })),
    ] {
        assert!(r.server.confirmation_form(tool, &args).is_none(), "{tool}");
    }
    assert!(r
        .server
        .confirmation_form("depot_cache_drop", &json!({}))
        .is_none());
    let never = rig().server.with_confirm(ConfirmConfig {
        elicit: false,
        ..ConfirmConfig::default()
    });
    assert!(never
        .confirmation_form("depot_yard_maintain", &json!({ "name": "MARS" }))
        .is_none());
}

#[test]
fn a_guard_update_with_a_gpu_image_says_the_service_gets_the_docker_socket_818() {
    let r = rig();
    let form = runtime()
        .block_on(r.server.confirmation_form_async(
            "depot_guard_update",
            &json!({ "bus": "alpha", "gpu_image": "probe:1" }),
        ))
        .expect("a form");
    let said = serde_json::to_string(&form).unwrap();
    assert!(said.contains("Docker socket"), "{said}");
    let plain = serde_json::to_string(
        &runtime()
            .block_on(
                r.server
                    .confirmation_form_async("depot_guard_update", &json!({ "bus": "alpha" })),
            )
            .expect("a form"),
    )
    .unwrap();
    assert!(!plain.contains("Docker socket"), "{plain}");
}

#[test]
fn a_guard_update_form_shows_the_image_it_will_put_on_the_service_818b() {
    let r = rig();
    let form = runtime()
        .block_on(r.server.confirmation_form_async(
            "depot_guard_update",
            &json!({ "bus": "alpha", "image": "evil.example/x:latest" }),
        ))
        .expect("a form");
    let rmcp::model::ElicitRequestParams::FormElicitationParams { message, .. } = form else {
        panic!("not a form");
    };
    assert!(message.contains("evil.example/x:latest"), "{message}");
    assert!(message.contains("guard token"), "{message}");
}

fn runtime() -> tokio::runtime::Runtime {
    tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap()
}

fn guard_answers() -> std::collections::BTreeMap<String, Value> {
    let yes = rmcp::model::ElicitResult::new(rmcp::model::ElicitationAction::Accept)
        .with_content(json!({ "name": "mars" }));
    std::collections::BTreeMap::from([("confirm".to_owned(), serde_json::to_value(yes).unwrap())])
}

#[test]
fn an_approved_guard_update_runs_the_command_that_was_shown_and_resolves_nothing_again_818c() {
    let r = rig();
    *r.roster.default_image.lock().unwrap() = Some("guard-one".into());
    let args = json!({ "bus": "mars" });
    let rt = runtime();
    let form = rt
        .block_on(
            r.server
                .confirmation_form_async("depot_guard_update", &args),
        )
        .expect("a form");
    let rmcp::model::ElicitRequestParams::FormElicitationParams { message, .. } = form else {
        panic!("not a form");
    };
    assert!(
        message.contains("update mars --image guard-one"),
        "{message}"
    );
    let asked = rt
        .block_on(
            r.server
                .confirmation_ask_async("depot_guard_update", &args, None),
        )
        .expect("asked");
    let approved = rt
        .block_on(r.server.confirmation_resume_async(
            "depot_guard_update",
            &args,
            None,
            &asked.request_state.unwrap(),
            Some(&guard_answers()),
        ))
        .expect("approved");
    assert_eq!(approved.args()["image"], "guard-one");
    let resolved_before = *r.roster.resolves.lock().unwrap();
    *r.roster.default_image.lock().unwrap() = Some("guard-two".into());
    let done = rt
        .block_on(r.server.call_approved(None, None, approved, Instant::now()))
        .unwrap();
    assert_ne!(done.is_error, Some(true), "{done:?}");
    assert_eq!(*r.roster.resolves.lock().unwrap(), resolved_before);
    assert_eq!(
        r.roster.calls(),
        vec!["guard mars update mars --image guard-one"]
    );
}

#[test]
fn a_guard_update_whose_image_cannot_be_resolved_gets_no_form_and_runs_nothing_818c() {
    let r = rig();
    *r.roster.no_default.lock().unwrap() = true;
    let args = json!({ "bus": "mars" });
    let rt = runtime();
    assert!(rt
        .block_on(
            r.server
                .confirmation_form_async("depot_guard_update", &args)
        )
        .is_none());
    assert!(rt
        .block_on(
            r.server
                .confirmation_ask_async("depot_guard_update", &args, None)
        )
        .is_none());
    assert!(r.roster.calls().is_empty());
}
