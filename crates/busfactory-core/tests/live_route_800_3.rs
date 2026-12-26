use std::path::PathBuf;
use std::sync::{Arc, Mutex};

use busfactory_core::driver::discover::discover;
use busfactory_core::live::{LiveCap, PermissionMode};
use busfactory_core::route::compile::{compile, plan_hash};
use busfactory_core::route::host::{run, Grants, RoutePort, RouteSchedule, VendorStop};
use busfactory_core::route::{
    GateCall, GateVerdict, HostError, Route, RouteError, Runtime, StopHost, StopOutcome,
};
use busfactory_core::{DriverDef, DriverName, Redactor, ShiftId, ShiftStatus};
use indexmap::IndexMap;
use serde_json::Value;
use tokio_util::sync::CancellationToken;

const LIVE: &str = r#"
name = "fix"

[live]
permission_mode = "accept_edits"
mcp = ["depot_submit", "depot_read", "depot_read"]

[[stop]]
driver = "general"
runtime = "cli.claude"
live = true
prompt = "Fix {{input}} and run the tests."
gate = "cargo test"
"#;

const HEADLESS: &str = r#"
name = "fix"

[[stop]]
driver = "general"
runtime = "cli.claude"
prompt = "Fix {{input}} and run the tests."
"#;

fn drivers() -> IndexMap<DriverName, DriverDef> {
    let dir = tempfile::tempdir().unwrap();
    discover(None, dir.path(), None, &[], &[]).unwrap().drivers
}

fn plan_of(text: &str) -> Value {
    let wf = Route::parse("fix", text).unwrap();
    compile(&wf, text, &drivers(), &Redactor::new()).unwrap()
}

fn refused(text: &str) -> String {
    match Route::parse("fix", text) {
        Err(e) => e.to_string(),
        Ok(_) => panic!("the route loaded:\n{text}"),
    }
}

fn with_live(table: &str) -> String {
    LIVE.replacen(
        "[live]\npermission_mode = \"accept_edits\"\nmcp = [\"depot_submit\", \"depot_read\", \"depot_read\"]\n",
        &format!("[live]\n{table}\n"),
        1,
    )
}

#[test]
fn issue_800_3_a_live_stop_and_its_table_are_read() {
    let wf = Route::parse("fix", LIVE).unwrap();
    let live = wf.live.as_ref().unwrap();
    assert_eq!(live.permission_mode, PermissionMode::AcceptEdits);
    assert_eq!(live.mcp, [LiveCap::DepotRead, LiveCap::DepotSubmit]);
    assert!(wf.stops[0].live);
    assert!(!Route::parse("fix", HEADLESS).unwrap().stops[0].live);
}

#[test]
fn issue_800_3_live_stop_without_a_table_takes_the_safe_defaults() {
    let text = LIVE.split("[live]").next().unwrap().to_owned()
        + "[[stop]]\ndriver = \"general\"\nruntime = \"cli.claude\"\nlive = true\nprompt = \"go\"\n";
    let plan = plan_of(&text);
    assert_eq!(plan["live"]["permission_mode"], "default");
    assert_eq!(plan["live"]["mcp"], serde_json::json!([]));
}

#[test]
fn issue_800_3_a_mode_that_skips_checks_does_not_load() {
    for mode in [
        "bypass_permissions",
        "bypassPermissions",
        "dangerously_skip_permissions",
        "auto",
        "bypass",
        "skip",
        "",
    ] {
        let text = with_live(&format!("permission_mode = \"{mode}\""));
        assert!(
            matches!(Route::parse("fix", &text), Err(RouteError::Toml(_))),
            "{mode}: {:?}",
            Route::parse("fix", &text).map(|_| ())
        );
    }
    for mode in ["default", "accept_edits", "plan", "dont_ask"] {
        Route::parse("fix", &with_live(&format!("permission_mode = \"{mode}\""))).unwrap();
    }
}

#[test]
fn issue_800_3_extra_arguments_servers_and_environment_have_no_key() {
    for line in [
        "args = [\"--dangerously-skip-permissions\"]",
        "env = { A = \"b\" }",
        "mcp_servers = [\"files\"]",
        "servers = { files = { command = \"x\" } }",
        "settings = \"x.json\"",
        "allowed_tools = [\"Bash\"]",
        "model = \"opus\"",
        "cwd = \"/\"",
    ] {
        let why = refused(&with_live(line));
        assert!(why.contains("unknown field"), "{line}: {why}");
    }
}

#[test]
fn issue_800_3_only_the_two_depot_tools_can_be_asked_for() {
    for tool in ["depot_cancel", "depot_retry", "files", "Bash", ""] {
        refused(&with_live(&format!("mcp = [\"{tool}\"]")));
    }
}

#[test]
fn issue_800_3_live_belongs_to_a_cli_claude_stop_that_is_not_native() {
    for (runtime, extra) in [
        ("busfactory", ""),
        ("attached", ""),
        ("cli.codex", ""),
        ("cli.gemini", ""),
        ("cli.claude", "mode = \"native\"\n"),
    ] {
        let text = format!(
            "[[stop]]\ndriver = \"general\"\nruntime = \"{runtime}\"\nlive = true\n{extra}prompt = \"go\"\n"
        );
        let why = refused(&text);
        assert!(why.contains("live"), "{runtime}: {why}");
    }
}

#[test]
fn issue_800_3_a_table_without_a_live_stop_is_refused() {
    let text = HEADLESS.replacen("[[stop]]", "[live]\nmcp = []\n\n[[stop]]", 1);
    assert!(refused(&text).contains("[live]"));
}

#[test]
fn issue_800_3_the_plan_names_the_live_stop_and_the_table_and_never_a_skip() {
    let plan = plan_of(LIVE);
    assert_eq!(plan["live"]["permission_mode"], "accept_edits");
    assert_eq!(
        plan["live"]["mcp"],
        serde_json::json!(["depot_read", "depot_submit"])
    );
    let stop = &plan["stops"][0];
    assert_eq!(stop["live"], true);
    assert_eq!(stop["invocation"]["kind"], "live_cli");
    let all = plan.to_string();
    assert!(
        !all.contains("skip-permissions") && !all.contains("\"-p\""),
        "{all}"
    );
}

#[test]
fn issue_800_3_the_table_is_part_of_the_hash() {
    let a = plan_hash(&plan_of(LIVE));
    let b = plan_hash(&plan_of(&LIVE.replace("accept_edits", "plan")));
    let c = plan_hash(&plan_of(&LIVE.replace("\"depot_submit\", ", "")));
    let d = plan_hash(&plan_of(HEADLESS));
    assert_eq!([a == b, a == c, a == d, b == c], [false; 4]);
}

#[test]
fn issue_800_3_a_route_without_live_has_the_plan_it_always_had() {
    let plan = plan_of(HEADLESS);
    assert!(plan.get("live").is_none(), "{plan}");
    assert!(plan["stops"][0].get("live").is_none());
    assert_eq!(plan["stops"][0]["invocation"]["argv"][0], "-p");
    for (name, text) in busfactory_core::route::EXAMPLES {
        let plan = plan_of(text);
        assert!(plan.get("live").is_none(), "{name}");
    }
}

#[test]
fn issue_800_3_the_hashes_of_existing_routes_do_not_move() {
    let hashes: Vec<String> = busfactory_core::route::EXAMPLES
        .iter()
        .map(|(_, text)| plan_hash(&plan_of(text)))
        .chain([plan_hash(&plan_of(HEADLESS))])
        .collect();
    assert_eq!(hashes, GOLDEN);
}

const GOLDEN: [&str; 5] = [
    "sha256:b9d78c009b0e59458d3deb32c04bf9af844c3ce37affb57c12bc2f28c4cab81c",
    "sha256:4fb7b34766f7e48b8ca5a2cdbe83b680e6bcca72d84af9af3178180cf4730cc5",
    "sha256:9441743fe491d47dbbb37888b03ed3fcb55856b1e73242eeeeee6a58e59f6361",
    "sha256:83622ea992b8dcf8e20efd6cf9b5d214b917d2700448bcc4b947d927d536e98f",
    "sha256:9b06ff723519f634eca635a90dfc404bc55e189731df8fdc9c8086d5b846f167",
];

#[derive(Default)]
struct World {
    vendor: Mutex<Vec<String>>,
}

#[async_trait::async_trait]
impl StopHost for World {
    async fn run(
        &self,
        _: &DriverName,
        _: Option<&str>,
        prompt: String,
    ) -> Result<StopOutcome, HostError> {
        Ok(done(prompt))
    }

    async fn gate(&self, _: &str, _: &GateCall<'_>) -> Result<GateVerdict, HostError> {
        Ok(GateVerdict::Pass)
    }
}

fn done(text: String) -> StopOutcome {
    StopOutcome {
        status: ShiftStatus::Completed,
        summary: text.clone(),
        wrapped: text,
        error: None,
    }
}

struct Port(Arc<World>, PathBuf);

#[async_trait::async_trait]
impl RoutePort for Port {
    fn drivers(&self) -> IndexMap<DriverName, DriverDef> {
        drivers()
    }

    fn project(&self) -> Option<PathBuf> {
        Some(self.1.clone())
    }

    fn account(&self, _: &DriverName, _: ShiftId) -> (String, String) {
        ("anthropic".into(), "main".into())
    }

    async fn vendor(
        &self,
        stop: VendorStop,
        _: &CancellationToken,
    ) -> Result<StopOutcome, HostError> {
        self.0
            .vendor
            .lock()
            .unwrap()
            .push(stop.runtime.as_str().to_owned());
        Ok(done(stop.prompt))
    }
}

struct Setup {
    _dir: tempfile::TempDir,
    state: PathBuf,
    project: PathBuf,
    world: Arc<World>,
}

impl Setup {
    fn new() -> Self {
        let dir = tempfile::tempdir().unwrap();
        let state = dir.path().join("state");
        let project = dir.path().join("project");
        std::fs::create_dir_all(&project).unwrap();
        std::fs::create_dir_all(state.join("route-runs")).unwrap();
        Self {
            state,
            project,
            _dir: dir,
            world: Arc::default(),
        }
    }

    fn schedule(&self) -> RouteSchedule {
        RouteSchedule {
            root: self.state.join("route-runs"),
            grants: Mutex::new(None),
            by: "rom".into(),
            redactor: Redactor::new(),
            port: Arc::new(Port(self.world.clone(), self.project.clone())),
        }
    }

    fn approve(&self, text: &str) {
        let plan = plan_of(text);
        busfactory_core::live::Approvals::in_state(&self.state)
            .grant(
                &self.project,
                &plan,
                &busfactory_core::live::Approvals::seen(&self.project, &plan).unwrap(),
            )
            .unwrap();
    }

    async fn start(&self, text: &str, headless: bool) -> Result<(), String> {
        let wf = Route::parse("fix", text).unwrap();
        let schedule = self.schedule();
        run(
            &wf,
            text,
            "the bug",
            &schedule,
            &*self.world,
            ShiftId::new(),
            &CancellationToken::new(),
            Grants {
                route: "fix".into(),
                headless,
                ..Grants::default()
            },
        )
        .await
        .map(|_| ())
    }

    fn journeys(&self) -> usize {
        std::fs::read_dir(self.state.join("route-runs"))
            .unwrap()
            .count()
    }
}

#[tokio::test]
async fn issue_800_3_a_route_with_live_stops_does_not_start_without_an_approval() {
    let s = Setup::new();
    for headless in [false, true] {
        let why = s.start(LIVE, headless).await.unwrap_err();
        assert!(why.contains("busfactory route approve fix"), "{why}");
    }
    assert_eq!(s.journeys(), 0);
    assert!(s.world.vendor.lock().unwrap().is_empty());
}

#[tokio::test]
async fn issue_800_3_a_changed_route_asks_again_even_after_an_approval() {
    let s = Setup::new();
    s.approve(LIVE);
    let changed = LIVE.replace("run the tests", "run the tests and push");
    let why = s.start(&changed, true).await.unwrap_err();
    assert!(why.contains("busfactory route approve fix"), "{why}");
    assert_eq!(s.journeys(), 0);
}

#[tokio::test]
async fn issue_800_3_headless_is_the_only_way_to_the_headless_child() {
    let s = Setup::new();
    s.approve(LIVE);
    let without = s.start(LIVE, false).await;
    assert!(
        s.world.vendor.lock().unwrap().is_empty(),
        "a live stop ran as the headless child without --headless: {without:?}"
    );
    s.start(LIVE, true).await.unwrap();
    assert_eq!(
        *s.world.vendor.lock().unwrap(),
        [Runtime::ClaudeCli.as_str()]
    );
}

#[tokio::test]
async fn issue_800_3_a_route_without_live_stops_is_not_touched_by_the_approval() {
    let s = Setup::new();
    s.start(HEADLESS, false).await.unwrap();
    assert_eq!(s.world.vendor.lock().unwrap().len(), 1);
    assert!(!s.state.join("live").exists());
}
