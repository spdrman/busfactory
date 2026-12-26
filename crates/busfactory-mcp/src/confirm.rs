//! The server's own question before a write or a run (E12, #107). When a client declared
//! `elicitation` (form mode), `route_create`, `route_update`, `route_run` and `driver_run` ask the
//! user to retype the route name (and, for a run, to accept a cost under the process cap)
//! before anything is written or started. A client without the capability, and
//! `--confirm never`, keep the epic's behaviour: the flags are the only gate. A client that can be
//! asked and a call whose target the question can't name (missing, empty, wrong type, unknown) is
//! refused: a question that cannot be put is never read as a question that is not due.
//!
//! Two shapes, one form:
//!
//! * `2025-11-25`: one `elicitation/create` sent to the client in the middle of the call.
//! * `2026-07-28`: server-initiated requests are gone, so the call answers `input_required` with
//!   the form and a `requestState`; the client retries the same call with `inputResponses` and
//!   the state untouched. The state is attacker-controlled input: it is an HMAC-SHA256 seal
//!   (rmcp's `RequestStateCodec`, key made per process and never stored) over a nonce, bound by
//!   its associated data to the tool, the exact arguments and the client's `clientInfo`, good for
//!   ten minutes and for one use.
//!
//! The form never carries a credential or anything shaped like one: `name` is a route name the
//! tool would have to accept anyway, and `max_cost_usd` is a number.

use std::collections::{BTreeMap, HashMap};
use std::net::SocketAddr;
use std::sync::Mutex;
use std::time::{Duration, Instant};

use busfactory_depot_core::probe::HostReport;
use rmcp::model::{
    CallToolRequestParams, CallToolResponse, CallToolResult, ContentBlock, ElicitRequest,
    ElicitRequestParams, ElicitResult, ElicitationAction, ElicitationSchema, Implementation,
    InputRequest, InputRequiredResult, InputResponses, RequestStateCodec, SealOptions,
};
use rmcp::service::{RequestContext, RoleServer};
use rmcp::ErrorData;
use serde_json::{json, Value};

use busfactory_core::driver::{DriverDef, Role};
use busfactory_core::mcp_tools::{by_name, Confirmation, Cost};
use busfactory_core::route;
use busfactory_core::route::cost_words::{stops_once, CostOf};
use busfactory_core::tools::effective_tools;

use crate::plan::{quote, say, sorted, Plan, World};
use crate::Server;

mod approval {
    use super::*;

    pub struct Approved {
        plan: Plan,
        max_cost_usd: Option<f64>,
    }

    impl std::fmt::Debug for Approved {
        fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
            f.debug_struct("Approved")
                .field("tool", &self.plan.tool)
                .finish()
        }
    }

    impl Approved {
        pub(super) fn new(plan: Plan, max_cost_usd: Option<f64>) -> Self {
            Self { plan, max_cost_usd }
        }

        pub(crate) fn max_cost_usd(&self) -> Option<f64> {
            self.max_cost_usd
        }

        pub fn tool(&self) -> &str {
            &self.plan.tool
        }

        pub fn args(&self) -> &Value {
            &self.plan.args
        }

        pub(crate) fn plan(&self) -> &Plan {
            &self.plan
        }
    }

    pub(crate) struct Decision {
        approved: Option<Approved>,
    }

    impl Decision {
        pub(super) fn unasked() -> Self {
            Self { approved: None }
        }

        pub(crate) fn into_approval(self) -> Option<Approved> {
            self.approved
        }
    }

    impl From<Approved> for Decision {
        fn from(approved: Approved) -> Self {
            Self {
                approved: Some(approved),
            }
        }
    }

    pub(crate) struct Ticket {
        name: String,
        args: Value,
        world: Option<World>,
        resolved: bool,
    }

    impl Ticket {
        pub(super) fn open(name: &str, args: Value) -> Self {
            Self {
                name: name.to_owned(),
                args,
                world: None,
                resolved: false,
            }
        }

        pub(super) fn planned(plan: Plan) -> Self {
            Self {
                name: plan.tool,
                args: plan.args,
                world: plan.world,
                resolved: true,
            }
        }

        pub(crate) fn name(&self) -> &str {
            &self.name
        }

        pub(crate) fn args(&self) -> &Value {
            &self.args
        }

        pub(crate) fn world(&self) -> Option<&World> {
            self.world.as_ref()
        }

        pub(crate) fn resolved(&self) -> bool {
            self.resolved
        }
    }
}

pub use approval::Approved;
pub(crate) use approval::{Decision, Ticket};

pub(crate) enum Gate {
    Stop(CallToolResponse),
    Refused(ErrorData),
    NoQuestionNeeded(Decision),
    Approved(Decision),
}

pub(crate) enum Outcome {
    NoQuestionNeeded,
    Refused(String),
    Ask,
}

pub(crate) fn outcome(tool: &str, elicit: bool, declared: bool) -> Outcome {
    if !elicit || !gated(tool) {
        return Outcome::NoQuestionNeeded;
    }
    if declared {
        return Outcome::Ask;
    }
    if by_name(tool).is_some_and(|r| r.person) {
        return Outcome::Refused(format!(
            "{tool} has to be confirmed by a person and this client cannot be asked (it did not declare elicitation), so nothing was done. A person can start the server with --confirm never to run it without being asked"
        ));
    }
    Outcome::NoQuestionNeeded
}

pub(crate) fn names_the_tool(tool: &str) -> bool {
    crate::depot_admin::is_ours(tool) || tool == crate::setup::APPLY
}

fn gated(tool: &str) -> bool {
    by_name(tool).is_some_and(|r| r.confirmation != Confirmation::None)
}

fn session_gated(tool: &str) -> bool {
    by_name(tool).is_some_and(|r| r.session_gate)
}

fn cost_capped(tool: &str) -> bool {
    by_name(tool).is_some_and(|r| r.cost == Cost::Capped)
}

/// How much of a session id the form asks for, from its end.
const SESSION_SHORT: usize = 8;

/// How long a legacy client has to answer the form.
const ASK_TIMEOUT: Duration = Duration::from_secs(300);

/// One message for every way a `requestState` can fail (the codec's own advice: the detail is for
/// logs, not for the caller that may be forging it).
const REFUSED: &str = "the confirmation is not valid: it was edited, expired, already used, belongs to another call, or what the call would do changed since you approved. \
Nothing was written or started. Call the tool again to be asked again.";

/// How `Server` confirms, set once at start. The three move together: `busfactory mcp --confirm`
/// fills `elicit`, the run tools fill `run_cap_usd` with their process-wide cost cap, and the
/// tests shorten `ttl`.
#[derive(Clone, Debug)]
pub struct ConfirmConfig {
    /// `--confirm elicit` (the default) is true, `--confirm never` is false.
    pub elicit: bool,
    /// The cap a `route_run` or `driver_run` confirmation may accept. `None` leaves the field out.
    pub run_cap_usd: Option<f64>,
    /// How long a `2026-07-28` `requestState` is good for.
    pub ttl: Duration,
}

impl Default for ConfirmConfig {
    fn default() -> Self {
        Self {
            elicit: true,
            run_cap_usd: None,
            ttl: Duration::from_secs(600),
        }
    }
}

pub(crate) struct Confirm {
    config: ConfirmConfig,
    codec: RequestStateCodec,
    used: Mutex<HashMap<String, Instant>>,
}

impl Confirm {
    pub(crate) fn new(config: ConfirmConfig) -> Self {
        let key = rand::random::<[u8; RequestStateCodec::MIN_KEY_LENGTH]>();
        let codec =
            RequestStateCodec::try_new(key.to_vec()).expect("32 bytes is the minimum key length");
        Self {
            config,
            codec,
            used: Mutex::new(HashMap::new()),
        }
    }
}

fn binding(tool: &str, args: &Value, client: Option<&Implementation>, plan: &Plan) -> Vec<u8> {
    let who = client.map_or(String::new(), |c| format!("{}\u{1}{}", c.name, c.version));
    format!(
        "busfactory-mcp-confirm\u{0}{tool}\u{0}{}\u{0}{who}\u{0}{}",
        sorted(args),
        plan.fingerprint()
    )
    .into_bytes()
}

fn not_frozen_sentence() -> String {
    format!(
        " This is not frozen and is read when it is used: {}.",
        crate::NOT_FROZEN.join(", ")
    )
}

fn hooks_line(message: &mut String, hooks: &Value, sentence: &'static str) {
    for (event, specs) in hooks.as_object().into_iter().flatten() {
        for spec in specs.as_array().into_iter().flatten() {
            let command = spec["command"]
                .as_str()
                .or_else(|| spec["prompt"].as_str())
                .or_else(|| spec["url"].as_str())
                .unwrap_or("");
            message.push_str(&say(sentence, &[event, command]));
        }
    }
}

fn generic_message(tool: &str, args: &Value, name: &str) -> String {
    match tool {
        "session_send" => say("Confirm: send a prompt to the live busfactory session {}.", &[name]),
        "session_command" => say("Confirm: run a command in the live busfactory session {}.", &[name]),
        "session_cancel" => say("Confirm: cancel a run in the live busfactory session {}.", &[name]),
        "session_permission" => say("Confirm: answer a permission prompt of the live busfactory session {}.", &[name]),
        "attached_journey_resume" => say("Confirm: carry on an attached journey in the live busfactory session {}.", &[name]),
        "attached_journey_cancel" => say("Confirm: cancel an attached journey in the live busfactory session {}.", &[name]),
        "attached_route_run" => say("Confirm: start the route {} on your attached session.", &[name]),
        "route_run" => say("Confirm: start a journey of the route {}.", &[name]),
        "journey_resume" => say("Confirm: carry on a journey of the route {}.", &[name]),
        "driver_run" => say("Confirm: start a shift of the driver {}.", &[name]),
        "driver_eval" => say("Confirm: run every eval case of the driver {}: each case starts a run of it, which costs what it costs, and then runs the case's done_when command.", &[name]),
        "config_edit" => say(
            "Confirm: set {} in the user config to {}.",
            &[args["key"].as_str().unwrap_or("?"), &args["value"].to_string()],
        ),
        t if crate::cmd::changes(t) => say("Confirm: run {} on this project ({}).", &[t, name]),
        "route_update" => say("Confirm: overwrite the route {}.", &[name]),
        _ => say("Confirm: create the route {}.", &[name]),
    }
}

impl Server {
    pub fn with_confirm(mut self, config: ConfirmConfig) -> Self {
        self.confirm = Confirm::new(config);
        self
    }

    pub(crate) fn plan(
        &self,
        tool: &str,
        args: &Value,
        world: Option<&World>,
    ) -> Result<Plan, String> {
        if !gated(tool) {
            return Err(format!("{tool} asks nothing"));
        }
        let name = self
            .confirmation_target(tool, args)
            .ok_or("the call names no target the confirmation can ask about")?;
        let n = name.as_str();
        let (resolved, message, world) = match tool {
            t if crate::depot_fleet::is_ours(t) && t != "depot_guard_update" => {
                let mut message = crate::depot_fleet::confirm_message(t, args, n);
                let named = crate::depot_fleet::bus_named(t, args);
                if let Some(label) = named {
                    match world.and_then(|w| w.bus.as_ref()) {
                        Some((id, host)) => {
                            message.push_str(&say(
                                " That name is the node {} on the host {}, and that node is the one changed.",
                                &[id, host],
                            ));
                            if t == "depot_bus_check_out" {
                                let names = if label.eq_ignore_ascii_case(host) {
                                    host.clone()
                                } else {
                                    format!("{label}, {host}")
                                };
                                message.push_str(&say(
                                    " The names it looks for in fleet.expected_buses: {}.",
                                    &[&names],
                                ));
                            }
                        }
                        None if t == "depot_cache_drop" => message.push_str(&say(
                            " {} is not in the fleet now, so what is forgotten is the name as given.",
                            &[label],
                        )),
                        None => {
                            return Err(format!(
                                "{} is not a bus of the fleet, so there is nothing to show",
                                quote(label)
                            ))
                        }
                    }
                }
                (args.clone(), message, named.and(world.cloned()))
            }
            crate::setup::APPLY => {
                let reports = world
                    .and_then(|w| w.reports.as_deref())
                    .ok_or("the hosts have to be probed before the steps are known")?;
                (
                    args.clone(),
                    self.setup_message(args, reports)?,
                    world.cloned(),
                )
            }
            "depot_guard_update" => {
                let guard = world
                    .and_then(|w| w.guard.clone())
                    .ok_or("the guard image and command could not be worked out, so there is nothing to show")?;
                let mut resolved = args.clone();
                resolved["image"] = json!(guard.image);
                let message = format!(
                    "{}{}",
                    crate::depot_fleet::confirm_message(tool, &resolved, n),
                    say(" The command it runs here: {}", &[&guard.command])
                );
                let message = format!(
                    "{message} {}",
                    if guard.image.contains("@sha256:") {
                        "The image is pinned by its digest."
                    } else {
                        "The image is named by a tag, not a digest: the tag can point at another image by the time it is pulled."
                    }
                );
                (resolved, message, world.cloned())
            }
            t if crate::depot_admin::is_ours(t) => {
                let (resolved, message) = self.admin_plan(t, args)?;
                (resolved, message, None)
            }
            t if t.starts_with("extension_") => {
                let (resolved, message) = self.extension_plan(t, args)?;
                (resolved, message, None)
            }
            t if crate::SESSION_PLANNED_TOOLS.contains(&t) => {
                let planned = world
                    .and_then(|w| w.resolved.as_ref())
                    .ok_or("what the session would start could not be worked out, so there is nothing to show")?
                    .as_ref()
                    .map_err(Clone::clone)?;
                let mut resolved = args.clone();
                resolved["expect"] = planned["fingerprint"].clone();
                let mut message = generic_message(tool, args, n);
                message.push_str(&say(
                    " The session read the route {} from {} ({} scope), whose text has the digest {}. It compares that digest again when it starts and refuses if it moved.",
                    &[
                        planned["route"].as_str().unwrap_or(""),
                        planned["path"].as_str().unwrap_or(""),
                        planned["scope"].as_str().unwrap_or(""),
                        planned["route_sha256"].as_str().unwrap_or(""),
                    ],
                ));
                message.push_str(&not_frozen_sentence());
                (resolved, message, None)
            }
            t if crate::RESOLVING_TOOLS.contains(&t) => {
                let planned = world
                    .and_then(|w| w.resolved.as_ref())
                    .ok_or("what would run could not be worked out, so there is nothing to show")?
                    .as_ref()
                    .map_err(Clone::clone)?;
                let mut resolved = args.clone();
                resolved["expect"] = planned["fingerprint"].clone();
                let message = if t == "driver_eval" {
                    eval_message(planned)
                } else {
                    self.run_message(t, args, n, planned)?
                };
                (resolved, message, None)
            }
            _ => {
                let mut message = generic_message(tool, args, n);
                message.push_str(&self.inputs_note(tool, args)?);
                (args.clone(), message, None)
            }
        };
        Ok(Plan {
            tool: tool.to_owned(),
            args: resolved,
            given: args.clone(),
            message,
            world,
        })
    }

    fn run_message(
        &self,
        tool: &str,
        args: &Value,
        name: &str,
        planned: &Value,
    ) -> Result<String, String> {
        let mut message = generic_message(tool, args, name);
        if let Some(stops) = planned["route"]["stops"].as_array() {
            let roster = self.roster()?;
            for stop in stops {
                let driver = stop["driver"]["name"].as_str().unwrap_or("");
                if stop["driver"]["missing"] == true
                    || (tool != "journey_resume" && !roster.iter().any(|d| d.as_str() == driver))
                {
                    return Err(format!(
                        "the route uses the driver {driver}, which this server does not list, so nothing was started"
                    ));
                }
            }
        }
        let driver_line = |message: &mut String, who: &str, driver: &Value| {
            if driver["built_in"] == true {
                message.push_str(&say(
                    " {} is the built-in driver {}.",
                    &[who, driver["name"].as_str().unwrap_or("")],
                ));
            } else {
                message.push_str(&say(
                    " {} is the driver {}, defined in {} ({} scope).",
                    &[
                        who,
                        driver["name"].as_str().unwrap_or(""),
                        driver["path"].as_str().unwrap_or(""),
                        driver["scope"].as_str().unwrap_or(""),
                    ],
                ));
            }
            message.push_str(&say(
                " Its model is {}.",
                &[driver["model"].as_str().unwrap_or("")],
            ));
            if let Some(cap) = driver["max_cost_usd"].as_f64() {
                message.push_str(&say(" It stops at {} dollars.", &[&cap.to_string()]));
            }
            if let Some(command) = driver["done_when"].as_str() {
                message.push_str(&say(" Its done_when runs {}.", &[command]));
            }
            for (event, specs) in driver["hooks"].as_object().into_iter().flatten() {
                for spec in specs.as_array().into_iter().flatten() {
                    let command = spec["command"]
                        .as_str()
                        .or_else(|| spec["prompt"].as_str())
                        .or_else(|| spec["url"].as_str())
                        .unwrap_or("");
                    message.push_str(&say(" A hook of it runs on {}: {}.", &[event, command]));
                }
            }
        };
        if tool != "journey_resume" {
            let lead = planned["lead"]["name"].as_str().unwrap_or("");
            if !self.roster()?.iter().any(|d| d.as_str() == lead) {
                return Err(format!(
                    "no driver named {lead} that this server lists, so nothing was started"
                ));
            }
            driver_line(&mut message, "The lead", &planned["lead"]);
        }
        if planned["route"].is_object() {
            message.push_str(&say(
                " The route is read from {} ({}).",
                &[
                    planned["route"]["path"].as_str().unwrap_or(""),
                    planned["route"]["scope"].as_str().unwrap_or(""),
                ],
            ));
            for stop in planned["route"]["stops"].as_array().into_iter().flatten() {
                let label = format!("Stop {}", stop["stop"].as_str().unwrap_or(""));
                driver_line(&mut message, &label, &stop["driver"]);
                if let Some(gate) = stop["gate"].as_str() {
                    message.push_str(&say(" Its gate runs {}.", &[gate]));
                }
            }
        }
        hooks_line(
            &mut message,
            &planned["config_hooks"],
            " A hook of the config runs on {}: {}.",
        );
        message.push_str(&say(
            " The config read is {}. It is loaded once, compared with what you approve here, and the run gets that same copy, so a change to anything above after this question refuses the run.",
            &[planned["config"].as_str().unwrap_or("")],
        ));
        message.push_str(&not_frozen_sentence());
        Ok(message)
    }

    fn inputs_note(&self, tool: &str, args: &Value) -> Result<String, String> {
        let mut said = String::new();
        let mut note = |what: &str, path: std::path::PathBuf| -> Result<(), String> {
            let (real, sha) = crate::digest::of(&path)?;
            said.push_str(&say(
                " It reads {} {} with the digest {}.",
                &[what, &real.to_string_lossy(), &sha],
            ));
            Ok(())
        };
        for given in crate::cmd::input_paths(tool, args) {
            note("the files in", self.project.join(given))?;
        }
        if said.is_empty() {
            let reads_a_file = [
                "route_run",
                "driver_run",
                "journey_resume",
                "attached_route_run",
                "attached_journey_resume",
            ]
            .contains(&tool);
            if reads_a_file {
                said.push_str(" The file is read when it starts, so a later edit runs as edited.");
            } else if crate::cmd::changes(tool) {
                said.push_str(
                    " What it names is read when it runs, so a later edit is used as edited.",
                );
            }
        }
        Ok(said)
    }

    fn setup_message(&self, args: &Value, reports: &[HostReport]) -> Result<String, String> {
        let setup = self.setup.as_ref().ok_or("no setup backend")?;
        let mut lines = vec!["Confirm: run the setup on these hosts, step by step.".to_owned()];
        for host in args["hosts"].as_array().into_iter().flatten() {
            let field =
                |key: &str, none: &'static str| host[key].as_str().unwrap_or(none).to_owned();
            lines.push(say(
                "  host {} over ssh {} at address {}",
                &[
                    &field("name", "?"),
                    &field("ssh", "(this machine)"),
                    &field("address", "(none)"),
                ],
            ));
        }
        let plan = setup.plan(reports);
        let steps = plan["steps"].as_array().cloned().unwrap_or_default();
        if steps.is_empty() {
            lines.push(say("  no steps: {}", &[&plan.to_string()]));
        }
        for step in steps {
            let field = |key: &str| step[key].as_str().unwrap_or("").to_owned();
            lines.push(say(
                "  step {} on {}: {}",
                &[&field("id"), &field("host"), &field("summary")],
            ));
        }
        Ok(lines.join("\n"))
    }

    pub fn confirmation_form(&self, tool: &str, args: &Value) -> Option<ElicitRequestParams> {
        let plan = self.plan(tool, args, None).ok()?;
        self.form_from(&plan, args)
    }

    pub async fn confirmation_form_async(
        &self,
        tool: &str,
        args: &Value,
    ) -> Option<ElicitRequestParams> {
        let world = self.world(tool, args, None).await;
        let plan = self.plan(tool, args, world.as_ref()).ok()?;
        self.form_from(&plan, args)
    }

    pub(crate) async fn world(
        &self,
        tool: &str,
        args: &Value,
        cancelled: Option<Box<dyn Fn() -> bool + Send>>,
    ) -> Option<World> {
        match tool {
            crate::setup::APPLY => {
                let shell = self.host_shell.as_ref()?;
                let reports = crate::hosts::probe_reports(shell, args, tool).await.ok()?;
                Some(World {
                    reports: Some(reports),
                    ..World::default()
                })
            }
            t if crate::depot_fleet::bus_named(t, args).is_some() => {
                let label = crate::depot_fleet::bus_named(t, args)?;
                let buses = self.depot.as_ref()?.client.buses().await.ok()?.buses;
                let by_hostname = buses
                    .iter()
                    .find(|b| b.hostname.eq_ignore_ascii_case(label) || b.id == label);
                let mut by_label = buses.iter().filter(|b| {
                    b.host
                        .as_deref()
                        .is_some_and(|h| h.eq_ignore_ascii_case(label))
                });
                let found = by_hostname.or_else(|| match (by_label.next(), by_label.next()) {
                    (Some(only), None) => Some(only),
                    _ => None,
                });
                Some(World {
                    bus: found.map(|b| (b.id.clone(), b.hostname.clone())),
                    ..World::default()
                })
            }
            t if crate::SESSION_PLANNED_TOOLS.contains(&t) => {
                let (target, input) = match t {
                    "attached_route_run" => (
                        args.get("name").and_then(Value::as_str)?,
                        args.get("input").and_then(Value::as_str).unwrap_or(""),
                    ),
                    _ => (args.get("journey_id").and_then(Value::as_str)?, ""),
                };
                let asked = self.session.as_ref()?.call_quick(
                    t,
                    json!({ "op": "attached_plan", "tool": t, "target": target, "input": self.redactor.redact(input) }),
                );
                let planned = asked.map_err(|why| {
                    if why.contains("unknown op") {
                        "the live session is older than this server and cannot say what it would start, so nothing was started".to_owned()
                    } else {
                        why
                    }
                });
                Some(World {
                    resolved: Some(planned.map(|answer| answer["plan"].clone())),
                    ..World::default()
                })
            }
            t if crate::RESOLVING_TOOLS.contains(&t) => {
                let tail = match t {
                    "driver_eval" => args
                        .get("name")
                        .and_then(Value::as_str)
                        .map(|name| vec!["driver".to_owned(), "eval".into(), name.to_owned()])
                        .ok_or_else(|| "driver_eval: name is text".to_owned()),
                    other => crate::run::run_tail(other, &crate::run::without_expect(args)),
                };
                let planned = match (tail, self.child_spec()) {
                    (Ok(mut argv), Ok(spec)) => {
                        argv.insert(0, "--plan".to_owned());
                        let (alive, gone) = tokio::sync::oneshot::channel::<()>();
                        let mut gone = gone;
                        let stop: Box<dyn FnMut() -> bool + Send> = Box::new(move || {
                            matches!(
                                gone.try_recv(),
                                Err(tokio::sync::oneshot::error::TryRecvError::Closed)
                            ) || cancelled.as_ref().is_some_and(|cancelled| cancelled())
                        });
                        let done = tokio::task::spawn_blocking(move || {
                            spec.run(&argv, Duration::from_secs(30), Some(stop))
                        })
                        .await
                        .map_err(|e| format!("the plan child could not be waited for: {e}"))
                        .and_then(|done| done);
                        drop(alive);
                        match done {
                            Ok(done) if done.code == 0 => done.json(),
                            Ok(done) => Err(format!(
                                "busfactory could not work out what it would run, exit {}: {}",
                                done.code,
                                done.stderr.trim()
                            )),
                            Err(why) => Err(why),
                        }
                    }
                    (Err(why), _) | (_, Err(why)) => Err(why),
                };
                Some(World {
                    resolved: Some(planned),
                    ..World::default()
                })
            }
            "depot_guard_update" => {
                let fleet = self.fleet.as_ref()?;
                let bus = args.get("bus")?.as_str()?;
                let image = args.get("image").and_then(Value::as_str);
                let gpu = args.get("gpu_image").and_then(Value::as_str).map(|g| {
                    (
                        g,
                        args.get("gpu_expect").and_then(Value::as_u64).unwrap_or(1) as u32,
                    )
                });
                Some(World {
                    guard: fleet.guard_resolve(bus, image, gpu).await.ok(),
                    ..World::default()
                })
            }
            _ => None,
        }
    }

    fn form_from(&self, plan: &Plan, args: &Value) -> Option<ElicitRequestParams> {
        let tool = plan.tool.as_str();
        if !self.confirm.config.elicit || !gated(tool) {
            return None;
        }
        let name = self.confirmation_target(tool, args)?;
        let len = name.chars().count();
        let session = session_gated(tool);
        let (title, description) = match session {
            true => (
                "Session",
                "Type the session id shown above again to confirm.",
            ),
            false if crate::depot_fleet::is_ours(tool) || crate::cmd::changes(tool) => {
                ("Name", "Type the name shown above again to confirm.")
            }
            false if names_the_tool(tool) => (
                "Tool name",
                "Type the tool name shown above again to confirm.",
            ),
            false if tool == "driver_run" => (
                "Driver name",
                "Type the name of the driver again to confirm.",
            ),
            false if tool.starts_with("extension_") => (
                "Extension id",
                "Type the id of the extension shown above again to confirm.",
            ),
            false => ("Route name", "Type the name of the route again to confirm."),
        };
        let mut properties = json!({
            "name": {
                "type": "string",
                "title": title,
                "description": description,
                "minLength": len,
                "maxLength": len,
            },
        });
        let mut required = vec!["name"];
        let cap = self
            .confirm
            .config
            .run_cap_usd
            .filter(|_| cost_capped(tool));
        if let Some(cap) = cap {
            properties["max_cost_usd"] = json!({
                "type": "number",
                "title": "Cost cap (USD)",
                "description": format!("{} {cap} USD is the highest limit you can give.", self.cost_holds(tool, args)),
                "minimum": 0,
                "maximum": cap,
            });
            required.push("max_cost_usd");
        }
        let schema = json!({ "type": "object", "properties": properties, "required": required });
        let schema = ElicitationSchema::from_json_schema(schema.as_object()?.clone()).ok()?;
        Some(ElicitRequestParams::FormElicitationParams {
            meta: None,
            message: self.redactor.redact(&plan.message).into_owned(),
            requested_schema: schema,
        })
    }

    /// What the form asks the user to retype: the route's name, or the last eight characters
    /// (the random part) of the live session's id.
    pub fn confirmation_target(&self, tool: &str, args: &Value) -> Option<String> {
        if crate::depot_fleet::is_ours(tool) {
            return crate::depot_fleet::target(tool, args);
        }
        if session_gated(tool) {
            let id = self.session.as_ref()?.target().ok()?;
            // The tail of a ulid is its random part; the head is a timestamp that sessions
            // started minutes apart share.
            let chars: Vec<char> = id.chars().collect();
            return Some(
                chars[chars.len().saturating_sub(SESSION_SHORT)..]
                    .iter()
                    .collect(),
            );
        }
        if tool == "journey_resume" {
            // The run names no route in its arguments: the one its journal was planned from.
            let id = args.get("journey_id")?.as_str()?.parse().ok()?;
            let plan = self.runs.as_ref()?.plan_of(id)?;
            return plan["route"]["name"]
                .as_str()
                .filter(|n| !n.is_empty())
                .map(str::to_owned);
        }
        if let Some(id) = crate::extension_tools::target(tool, args) {
            return Some(id);
        }
        if names_the_tool(tool) {
            return Some(tool.to_owned());
        }
        // A command tool without a name of its own (init, config init) retypes the tool's name.
        let own = args
            .get("name")
            .and_then(Value::as_str)
            .filter(|n| !n.is_empty());
        if crate::cmd::changes(tool) {
            return Some(own.unwrap_or(tool).to_owned());
        }
        own.map(str::to_owned)
    }

    pub fn confirmation_check(
        &self,
        tool: &str,
        args: &Value,
        answer: &ElicitResult,
    ) -> Result<Option<f64>, String> {
        match answer.action {
            ElicitationAction::Accept => {}
            ElicitationAction::Decline => {
                return Err("the user declined, so nothing was written or started".into())
            }
            _ => return Err("the user cancelled, so nothing was written or started".into()),
        }
        let content = answer.content.as_ref().and_then(Value::as_object);
        let typed = content.and_then(|c| c.get("name")).and_then(Value::as_str);
        let want = self.confirmation_target(tool, args);
        if typed.is_none() || typed != want.as_deref() {
            return Err(match session_gated(tool) {
                true => "the id typed in the confirmation is not the session's, so nothing was sent".into(),
                false if crate::depot_fleet::is_ours(tool) => "the name typed in the confirmation is not the one asked for, so nothing was changed".into(),
                false if names_the_tool(tool) => "the tool name typed in the confirmation is not the tool's, so nothing was done".into(),
                false if crate::cmd::changes(tool) => "the name typed in the confirmation is not the one asked for, so nothing was started".into(),
                false if tool == "driver_run" => "the name typed in the confirmation is not the driver's name, so nothing was started".into(),
                false if tool.starts_with("extension_") => "the id typed in the confirmation is not the extension's, so nothing was changed".into(),
                false => "the name typed in the confirmation is not the route's name, so nothing was written or started".into(),
            });
        }
        self.confirmed_cost(tool, content.and_then(|c| c.get("max_cost_usd")))
    }

    fn cost_holds(&self, tool: &str, args: &Value) -> String {
        let text = |key: &str| args.get(key).and_then(Value::as_str).unwrap_or_default();
        let runs = self.runs.as_ref();
        let resumed = text("journey_id").parse().ok().zip(runs);
        let plan = match tool {
            "route_run" => {
                let dirs = route::dirs(&self.project, Some(&self.config));
                let found = route::list(&dirs)
                    .into_iter()
                    .find(|f| f.name == text("name"));
                found.and_then(|found| {
                    let parsed = route::Route::parse(&found.name, found.text.as_ref()?).ok()?;
                    self.plan_for(&parsed, found.text.as_ref()?).ok()
                })
            }
            _ => resumed.and_then(|(id, runs)| runs.plan_of(id)),
        };
        let starts_no_route = |def: &DriverDef| {
            let tools = effective_tools(def, Role::Lead, 0, true, 0);
            !tools.allow.iter().any(|allowed| allowed.tool == "route")
        };
        let alone = tool == "driver_run"
            && self.drivers().is_ok_and(|all| {
                let def = all
                    .drivers
                    .iter()
                    .find(|(name, _)| name.as_str() == text("name"));
                def.is_some_and(|(_, def)| starts_no_route(def))
            });
        let of = match &plan {
            Some(plan) => CostOf::Run {
                plan,
                headless: resumed.is_some_and(|(id, runs)| runs.is_headless(id)),
            },
            None if alone => CostOf::OneDriver,
            None => CostOf::Unknown,
        };
        let mut says = stops_once("this", &of);
        if tool == "journey_resume" {
            says.push_str(" What was spent before the resume doesn't count for it.");
        }
        self.redactor.redact(&says).into_owned()
    }

    fn confirmed_cost(&self, tool: &str, typed: Option<&Value>) -> Result<Option<f64>, String> {
        let cap = self.confirm.config.run_cap_usd;
        let Some(cap) = cap.filter(|_| cost_capped(tool)) else {
            return Ok(None);
        };
        let typed = typed.and_then(Value::as_f64);
        typed.filter(|usd| *usd > 0.0 && *usd <= cap).map(Some).ok_or_else(|| {
            format!("the confirmed cost cap is missing or not between 0 and {cap} USD, so nothing was started")
        })
    }

    /// The `2026-07-28` first leg: the form and a sealed `requestState`.
    pub fn confirmation_ask(
        &self,
        tool: &str,
        args: &Value,
        client: Option<&Implementation>,
    ) -> Option<InputRequiredResult> {
        self.ask_with(tool, args, client, None)
    }

    fn ask_with(
        &self,
        tool: &str,
        args: &Value,
        client: Option<&Implementation>,
        world: Option<&World>,
    ) -> Option<InputRequiredResult> {
        let plan = self.plan(tool, args, world).ok()?;
        let form = self.form_from(&plan, args)?;
        Some(self.seal_plan(&plan, args, client, form))
    }

    pub async fn confirmation_ask_async(
        &self,
        tool: &str,
        args: &Value,
        client: Option<&Implementation>,
    ) -> Option<InputRequiredResult> {
        let world = self.world(tool, args, None).await;
        self.ask_with(tool, args, client, world.as_ref())
    }

    pub async fn confirmation_resume_async(
        &self,
        tool: &str,
        args: &Value,
        client: Option<&Implementation>,
        state: &str,
        answers: Option<&InputResponses>,
    ) -> Result<Approved, String> {
        let world = self.world(tool, args, None).await;
        self.resume_with(tool, args, client, state, answers, world.as_ref())
    }

    fn seal_plan(
        &self,
        plan: &Plan,
        args: &Value,
        client: Option<&Implementation>,
        form: ElicitRequestParams,
    ) -> InputRequiredResult {
        let bound = binding(&plan.tool, args, client, plan);
        let state = self.confirm.codec.seal_with(
            ulid::Ulid::new().to_string().as_bytes(),
            &SealOptions::new()
                .associated_data(&bound)
                .ttl(self.confirm.config.ttl),
        );
        let asks = BTreeMap::from([(
            "confirm".to_owned(),
            InputRequest::Elicitation(ElicitRequest::new(form)),
        )]);
        InputRequiredResult::new(Some(asks), Some(state))
    }

    /// The `2026-07-28` retry: the state must open for this tool, these arguments, this client and
    /// the plan as it is now, must not have been used, and the answer must pass
    /// `confirmation_check`. A state is spent the moment it opens, whatever the answer was.
    pub fn confirmation_resume(
        &self,
        tool: &str,
        args: &Value,
        client: Option<&Implementation>,
        state: &str,
        answers: Option<&InputResponses>,
    ) -> Result<Approved, String> {
        self.resume_with(tool, args, client, state, answers, None)
    }

    fn resume_with(
        &self,
        tool: &str,
        args: &Value,
        client: Option<&Implementation>,
        state: &str,
        answers: Option<&InputResponses>,
        world: Option<&World>,
    ) -> Result<Approved, String> {
        let plan = self
            .plan(tool, args, world)
            .map_err(|_| REFUSED.to_owned())?;
        let nonce = self
            .confirm
            .codec
            .open_with(state, &binding(tool, args, client, &plan))
            .map_err(|_| REFUSED.to_owned())?;
        {
            let mut used = self.confirm.used.lock().unwrap_or_else(|e| e.into_inner());
            let now = Instant::now();
            used.retain(|_, at| now.duration_since(*at) < self.confirm.config.ttl);
            if used
                .insert(String::from_utf8_lossy(&nonce).into_owned(), now)
                .is_some()
            {
                return Err(REFUSED.to_owned());
            }
        }
        let answer = answers.and_then(|a| a.get("confirm")).ok_or(
            "the retry carried no answer to the confirmation, so nothing was written or started",
        )?;
        let answer: ElicitResult = serde_json::from_value(answer.clone()).map_err(|_| {
            "the answer to the confirmation is not an elicitation result".to_owned()
        })?;
        let max_cost_usd = self.confirmation_check(tool, args, &answer)?;
        self.note_answer(tool, args, client, None);
        Ok(Approved::new(plan, max_cost_usd))
    }

    fn note_answer(
        &self,
        tool: &str,
        args: &Value,
        client: Option<&Implementation>,
        addr: Option<SocketAddr>,
    ) {
        self.audit.record(
            client,
            addr,
            "confirm/answered",
            Some(tool),
            None,
            None,
            args,
            true,
            Duration::ZERO,
        );
    }

    pub(crate) fn ticket(&self, name: &str, args: &Value, approved: Option<Approved>) -> Ticket {
        if let Some(approved) = approved {
            return Ticket::planned(approved.plan().clone());
        }
        if gated(name) && !name.starts_with("extension_") {
            if let Ok(plan) = self.plan(name, args, None) {
                return Ticket::planned(plan);
            }
        }
        Ticket::open(name, args.clone())
    }

    /// The stop `call_tool` runs before the call: `Go(None)` lets it go on unasked, `Go(Some(_))`
    /// carries what the person was shown and said yes to, and `Stop` is the whole answer
    /// (`input_required`, or an `isError` result that says why).
    ///
    /// A client that did not declare `elicitation` is never asked, and a client that did is refused
    /// when the form can't name the target. A call to a tool that is off is let through (the `-32602` for that comes from `call`).
    /// Whoever answers, the server cannot tell a person from a client that answers for itself.
    pub(crate) async fn confirm(
        &self,
        request: &CallToolRequestParams,
        context: &RequestContext<RoleServer>,
        client: Option<&Implementation>,
        addr: Option<SocketAddr>,
    ) -> Gate {
        let tool = request.name.as_ref();
        let who = self.who(client);
        self.shared.sync(who);
        let args = request.arguments.clone().map_or(Value::Null, Value::Object);
        let started = Instant::now();
        if !self.shared.lists(who, tool) {
            if !gated(tool) {
                return Gate::NoQuestionNeeded(Decision::unasked());
            }
            self.audit.record(
                client,
                addr,
                "confirm/refused",
                Some(tool),
                None,
                None,
                &args,
                false,
                started.elapsed(),
            );
            return Gate::Refused(self.unknown_tool(tool));
        }
        let declared = context
            .client_capabilities()
            .and_then(|c| c.elicitation)
            .is_some_and(|e| e.form.is_some() || e.url.is_none());
        let refuse = |action: &str, text: String| {
            self.audit.record(
                client,
                addr,
                action,
                Some(tool),
                None,
                None,
                &args,
                false,
                started.elapsed(),
            );
            Gate::Stop(CallToolResponse::from(CallToolResult::error(vec![
                ContentBlock::text(text),
            ])))
        };
        match outcome(tool, self.confirm.config.elicit, declared) {
            Outcome::NoQuestionNeeded => return Gate::NoQuestionNeeded(Decision::unasked()),
            Outcome::Refused(text) => return refuse("confirm/refused", text),
            Outcome::Ask => {}
        }
        let ct = context.ct.clone();
        let world = self
            .world(tool, &args, Some(Box::new(move || ct.is_cancelled())))
            .await;
        let planned = self.plan(tool, &args, world.as_ref()).and_then(|plan| {
            self.form_from(&plan, &args)
                .map(|form| (plan, form))
                .ok_or_else(|| "no form can be built".to_owned())
        });
        let (plan, form) = match planned {
            Ok(planned) => planned,
            Err(why) => {
                return refuse("confirm/refused", format!("the call names no target the confirmation can ask about (the argument is missing, empty, of the wrong type or names nothing this server knows), or what it would do cannot be worked out ({}), so nothing was written or started", self.redactor.redact(&why)));
            }
        };
        let stateless = context
            .protocol_version()
            .is_some_and(|v| !v.has_initialize());

        let verdict = if stateless {
            match request.request_state.as_deref() {
                None => {
                    let asked = self.seal_plan(&plan, &args, client, form);
                    self.audit.record(
                        client,
                        addr,
                        "confirm/ask",
                        Some(tool),
                        None,
                        None,
                        &args,
                        true,
                        started.elapsed(),
                    );
                    return Gate::Stop(CallToolResponse::InputRequired(asked));
                }
                Some(state) => self.resume_with(
                    tool,
                    &args,
                    client,
                    state,
                    request.input_responses.as_ref(),
                    world.as_ref(),
                ),
            }
        } else {
            match context.peer.create_elicitation_with_timeout(form, Some(ASK_TIMEOUT)).await {
                Ok(answer) => match self.confirmation_check(tool, &args, &answer) {
                    Err(why) => Err(why),
                    Ok(max_cost_usd) => {
                        self.shared.sync(who);
                        let again = self.world(tool, &args, None).await;
                        let still_on = self.shared.lists(who, tool);
                        match self.plan(tool, &args, again.as_ref()) {
                            Ok(_) if !still_on => {
                                return Gate::Refused(self.unknown_tool(tool));
                            }
                            Ok(now) if now.fingerprint() == plan.fingerprint() => {
                                self.note_answer(tool, &args, client, addr);
                                Ok(Approved::new(now, max_cost_usd))
                            }
                            _ => Err("what the call would do changed after the question was put, so nothing was written or started. Call the tool again to be asked again".to_owned()),
                        }
                    }
                },
                Err(e) => Err(format!(
                    "the client did not answer the confirmation ({}), so nothing was written or started",
                    self.redactor.redact(&e.to_string())
                )),
            }
        };
        match verdict {
            Ok(approved) => Gate::Approved(Decision::from(approved)),
            Err(why) => refuse("confirm/refused", why),
        }
    }

    pub(crate) fn gate_in_process(
        &self,
        client: Option<&Implementation>,
        addr: Option<SocketAddr>,
        tool: &str,
        args: &Option<rmcp::model::JsonObject>,
    ) -> Result<Decision, Result<CallToolResult, ErrorData>> {
        let who = self.who(client);
        self.shared.sync(who);
        if !self.shared.lists(who, tool) {
            if !gated(tool) {
                return Ok(Decision::unasked());
            }
            self.audit.record(
                client,
                addr,
                "confirm/refused",
                Some(tool),
                None,
                None,
                &args.clone().map_or(Value::Null, Value::Object),
                false,
                Duration::ZERO,
            );
            return Err(Err(self.unknown_tool(tool)));
        }
        match outcome(tool, self.confirm.config.elicit, false) {
            Outcome::NoQuestionNeeded => Ok(Decision::unasked()),
            Outcome::Ask => Err(Ok(CallToolResult::error(vec![ContentBlock::text(format!(
                "{tool} has to be confirmed and a call made inside this process cannot be asked, so nothing was done"
            ))]))),
            Outcome::Refused(text) => {
                self.audit.record(
                    client,
                    addr,
                    "confirm/refused",
                    Some(tool),
                    None,
                    None,
                    &args.clone().map_or(Value::Null, Value::Object),
                    false,
                    Duration::ZERO,
                );
                Err(Ok(CallToolResult::error(vec![ContentBlock::text(text)])))
            }
        }
    }
}

fn eval_message(planned: &Value) -> String {
    let text = |key: &str| planned[key].as_str().unwrap_or("").to_owned();
    let mut message = say(
        "Confirm: run every eval case of the driver {}, on the model {}. Each case starts a run of it, which costs what it costs, and then runs the case's done_when command.",
        &[&text("driver"), &text("model")],
    );
    if planned["built_in"] == true {
        message.push_str(" The driver is built in, so no file stands behind it.");
    } else {
        message.push_str(&say(
            " The driver is defined in {} ({} scope).",
            &[&text("path"), &text("scope")],
        ));
    }
    if let Some(cap) = planned["max_cost_usd"].as_f64() {
        message.push_str(&say(" Each run stops at {} dollars.", &[&cap.to_string()]));
    }
    if let Some(command) = planned["driver_done_when"].as_str() {
        message.push_str(&say(" The driver's own done_when runs: {}.", &[command]));
    }
    hooks_line(
        &mut message,
        &planned["hooks"],
        " A hook of the driver runs on {}: {}.",
    );
    hooks_line(
        &mut message,
        &planned["config_hooks"],
        " A hook of the config runs on {}: {}.",
    );
    message.push_str(&say(
        " The cases are read from {} and run these done_when commands:",
        &[&text("cases_dir")],
    ));
    for case in planned["cases"].as_array().into_iter().flatten() {
        message.push_str(&say(
            " {}: {};",
            &[
                case["case"].as_str().unwrap_or(""),
                case["done_when"].as_str().unwrap_or(""),
            ],
        ));
    }
    message.push_str(&say(
        " The config read is {}. It is loaded once, compared with what you approve here, and every case runs that same copy, so a change to anything above after this question refuses the run.",
        &[&text("config")],
    ));
    message.push_str(&not_frozen_sentence());
    message
}

#[cfg(test)]
mod hooks_818j {
    use super::*;
    use serde_json::json;

    #[test]
    fn the_eval_form_names_the_config_hooks_and_the_drivers_apart_818j() {
        let hook = |c: &str| json!({ "stop": [{ "command": c }] });
        let cases = [
            (json!({}), json!({}), vec![], vec!["A hook of"]),
            (
                hook("cfg.sh"),
                json!({}),
                vec!["A hook of the config runs on \"stop\": \"cfg.sh\"."],
                vec!["A hook of the driver"],
            ),
            (
                json!({}),
                hook("drv.sh"),
                vec!["A hook of the driver runs on \"stop\": \"drv.sh\"."],
                vec!["A hook of the config"],
            ),
            (
                hook("cfg.sh"),
                hook("drv.sh"),
                vec![
                    "A hook of the config runs on \"stop\": \"cfg.sh\".",
                    "A hook of the driver runs on \"stop\": \"drv.sh\".",
                ],
                vec![],
            ),
        ];
        for (config_hooks, driver_hooks, shown, hidden) in cases {
            let message = eval_message(&json!({
                "driver": "d", "model": "m", "built_in": true, "cases": [],
                "hooks": driver_hooks, "config_hooks": config_hooks,
            }));
            for line in shown {
                assert!(message.contains(line), "{message}");
            }
            for line in hidden {
                assert!(!message.contains(line), "{message}");
            }
        }
    }
}
