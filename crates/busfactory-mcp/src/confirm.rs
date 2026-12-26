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

use rmcp::model::{
    CallToolRequestParams, CallToolResponse, CallToolResult, ContentBlock, ElicitRequest,
    ElicitRequestParams, ElicitResult, ElicitationAction, ElicitationSchema, Implementation,
    InputRequest, InputRequiredResult, InputResponses, RequestStateCodec, SealOptions,
};
use rmcp::service::{RequestContext, RoleServer};
use serde_json::{json, Value};

use busfactory_core::mcp_tools::{by_name, Confirmation, Cost};

use crate::Server;

pub(crate) fn names_the_tool(tool: &str) -> bool {
    crate::depot_admin::is_ours(tool) || tool == crate::setup::APPLY
}

fn is_bidi(c: char) -> bool {
    matches!(c, '\u{202a}'..='\u{202e}' | '\u{2066}'..='\u{2069}' | '\u{200b}'..='\u{200f}' | '\u{061c}' | '\u{feff}')
}

pub(crate) fn shown(text: &str) -> String {
    let mut quoted = String::from('"');
    for c in text.chars().filter(|c| !c.is_control() && !is_bidi(*c)) {
        if c == '"' || c == '\\' {
            quoted.push('\\');
        }
        quoted.push(c);
    }
    quoted.push('"');
    quoted
}

fn plain(text: &str) -> String {
    text.chars()
        .filter(|c| *c == '\n' || (!c.is_control() && !is_bidi(*c)))
        .collect()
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
const REFUSED: &str = "the confirmation is not valid: it was edited, expired, already used or belongs to another call. \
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
    /// Nonces already redeemed, with when. A state is single use; entries older than the ttl are
    /// dropped because the state they belong to has expired by then anyway.
    used: Mutex<HashMap<String, Instant>>,
    approved: Mutex<HashMap<Vec<u8>, (Instant, String)>>,
}

impl Confirm {
    /// A fresh key every time: states from another process, or from before a `with_confirm`,
    /// do not open.
    pub(crate) fn new(config: ConfirmConfig) -> Self {
        let key = rand::random::<[u8; RequestStateCodec::MIN_KEY_LENGTH]>();
        let codec =
            RequestStateCodec::try_new(key.to_vec()).expect("32 bytes is the minimum key length");
        Self {
            config,
            codec,
            used: Mutex::new(HashMap::new()),
            approved: Mutex::new(HashMap::new()),
        }
    }
}

/// The bytes a state is bound to: tool, arguments (keys sorted, so their order on the wire does
/// not matter) and who is calling. They are mixed into the tag and not stored in it.
fn binding(
    tool: &str,
    args: &Value,
    client: Option<&Implementation>,
    evidence: Option<&str>,
) -> Vec<u8> {
    fn sorted(v: &Value) -> Value {
        match v {
            Value::Object(m) => {
                let sorted: BTreeMap<&String, Value> =
                    m.iter().map(|(k, v)| (k, sorted(v))).collect();
                json!(sorted)
            }
            Value::Array(a) => Value::Array(a.iter().map(sorted).collect()),
            other => other.clone(),
        }
    }
    let who = client.map_or(String::new(), |c| format!("{}\u{1}{}", c.name, c.version));
    format!(
        "busfactory-mcp-confirm\u{0}{tool}\u{0}{}\u{0}{who}\u{0}{}",
        sorted(args),
        evidence.unwrap_or_default()
    )
    .into_bytes()
}

impl Server {
    /// Replaces how this server confirms (`--confirm`, the run cap, the ttl).
    pub fn with_confirm(mut self, config: ConfirmConfig) -> Self {
        self.confirm = Confirm::new(config);
        self
    }

    /// The form to put in front of the user for this call, or `None` when it can't be put: confirmation
    /// is off, the tool asks nothing, or the target to retype is missing. `confirm` refuses the call in
    /// the last case, so a `None` for a tool that asks is never a go-ahead.
    ///
    /// `name` is a string of exactly the route's length. rmcp's form schema has no `pattern`
    /// keyword, so the exact text is enforced here on the answer; the length bounds only stop a
    /// form that cannot match.
    pub fn confirmation_form(&self, tool: &str, args: &Value) -> Option<ElicitRequestParams> {
        let evidence = self.evidence(tool, args);
        self.form_for(tool, args, evidence.as_deref())
    }

    fn form_for(
        &self,
        tool: &str,
        args: &Value,
        evidence: Option<&str>,
    ) -> Option<ElicitRequestParams> {
        if !self.confirm.config.elicit || !gated(tool) {
            return None;
        }
        if tool == "depot_lab_host" && evidence.is_none() {
            return None;
        }
        if tool == "depot_disk_probe" && self.plan_lines(tool, args, None).is_empty() {
            return None;
        }
        let name = self.confirmation_target(tool, args)?;
        let name = name.as_str();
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
                "description": format!("The most this run may spend, at most {cap} USD."),
                "minimum": 0,
                "maximum": cap,
            });
            required.push("max_cost_usd");
        }
        let schema = json!({ "type": "object", "properties": properties, "required": required });
        let schema = ElicitationSchema::from_json_schema(schema.as_object()?.clone()).ok()?;
        let name = shown(name);
        let name = name.as_str();
        let message = match tool {
            "session_send" => {
                format!("Confirm: send a prompt to the live busfactory session {name}.")
            }
            "session_command" => {
                format!("Confirm: run a command in the live busfactory session {name}.")
            }
            "session_cancel" => {
                format!("Confirm: cancel a run in the live busfactory session {name}.")
            }
            "session_permission" => format!(
                "Confirm: answer a permission prompt of the live busfactory session {name}."
            ),
            "attached_journey_resume" => format!(
                "Confirm: carry on an attached journey in the live busfactory session {name}."
            ),
            "attached_journey_cancel" => format!(
                "Confirm: cancel an attached journey in the live busfactory session {name}."
            ),
            "attached_route_run" => {
                format!("Confirm: start the route {name} on your attached session.")
            }
            "route_run" => format!("Confirm: start a journey of the route {name}."),
            "journey_resume" => format!("Confirm: carry on a journey of the route {name}."),
            "driver_run" => format!("Confirm: start a shift of the driver {name}."),
            t if crate::depot_fleet::is_ours(t) => {
                crate::depot_fleet::confirm_message(t, args, name)
            }
            "depot_lab_host" | "depot_disk_probe" => format!(
                "Confirm: {}",
                crate::depot_admin::announce_with(tool, args, self.plan_lines(tool, args, evidence))
            ),
            t if names_the_tool(t) => {
                format!("Confirm: {}.", crate::depot_admin::announce(t, args))
            }
            "driver_eval" => format!(
                "Confirm: run every eval case of the driver {name}: each case starts a run of it, which costs what it costs, and then runs the case's done_when command."
            ),
            "config_edit" => format!(
                "Confirm: set {} in the user config to {}.",
                args["key"].as_str().unwrap_or("?"),
                args["value"]
            ),
            t if crate::cmd::changes(t) => format!("Confirm: run {t} on this project ({name})."),
            t if t.starts_with("extension_") => self.extension_confirmation(t, args, evidence),
            "route_update" => format!("Confirm: overwrite the route {name}."),
            _ => format!("Confirm: create the route {name}."),
        };
        Some(ElicitRequestParams::FormElicitationParams {
            meta: None,
            message: self.redactor.redact(&plain(&message)).into_owned(),
            requested_schema: schema,
        })
    }

    /// What the form asks the user to retype: the route's name, or the last eight characters
    /// (the random part) of the live session's id.
    fn confirmation_target(&self, tool: &str, args: &Value) -> Option<String> {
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

    /// Whether the user's answer lets the call go on. `Err` is the sentence for the `isError`
    /// result and names the user's choice.
    pub fn confirmation_check(
        &self,
        tool: &str,
        args: &Value,
        answer: &ElicitResult,
    ) -> Result<(), String> {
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
        if let Some(cap) = self
            .confirm
            .config
            .run_cap_usd
            .filter(|_| cost_capped(tool))
        {
            let cost = content
                .and_then(|c| c.get("max_cost_usd"))
                .and_then(Value::as_f64);
            if !cost.is_some_and(|c| c > 0.0 && c <= cap) {
                return Err(format!(
                    "the confirmed cost cap is missing or not between 0 and {cap} USD, so nothing was started"
                ));
            }
        }
        Ok(())
    }

    /// The `2026-07-28` first leg: the form and a sealed `requestState`.
    pub fn confirmation_ask(
        &self,
        tool: &str,
        args: &Value,
        client: Option<&Implementation>,
    ) -> Option<InputRequiredResult> {
        let evidence = self.evidence(tool, args);
        let form = self.form_for(tool, args, evidence.as_deref())?;
        let bound = binding(tool, args, client, evidence.as_deref());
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
        Some(InputRequiredResult::new(Some(asks), Some(state)))
    }

    /// The `2026-07-28` retry: the state must open for this tool, these arguments and this
    /// client, must not have been used, and the answer must pass `confirmation_check`. A state
    /// is spent the moment it opens, whatever the answer was.
    pub fn confirmation_resume(
        &self,
        tool: &str,
        args: &Value,
        client: Option<&Implementation>,
        state: &str,
        answers: Option<&InputResponses>,
    ) -> Result<(), String> {
        let evidence = self.evidence(tool, args);
        let nonce = self
            .confirm
            .codec
            .open_with(state, &binding(tool, args, client, evidence.as_deref()))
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
        self.confirmation_check(tool, args, &answer)?;
        self.approve(tool, args, client, evidence);
        Ok(())
    }

    /// The stop `call_tool` runs before `call`: `None` lets the call go on, `Some(response)` is
    /// the whole answer (`input_required`, or an `isError` result that says why).
    ///
    /// A client that did not declare `elicitation` is never asked, and a client that did is refused
    /// when the form can't name the target. A call to a tool that is off is let through (the `-32602` for that comes from `call`).
    pub(crate) async fn confirm(
        &self,
        request: &CallToolRequestParams,
        context: &RequestContext<RoleServer>,
        client: Option<&Implementation>,
        addr: Option<SocketAddr>,
    ) -> Option<CallToolResponse> {
        let tool = request.name.as_ref();
        if !self.confirm.config.elicit
            || !gated(tool)
            || !self
                .shared
                .tools_for(self.who(client))
                .iter()
                .any(|t| t.name == tool)
        {
            return None;
        }
        let declared = context.client_capabilities().and_then(|c| c.elicitation);
        let args = request.arguments.clone().map_or(Value::Null, Value::Object);
        let started = Instant::now();
        if !declared.is_some_and(|e| e.form.is_some() || e.url.is_none()) {
            if !by_name(tool).is_some_and(|r| r.person) {
                return None;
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
            return Some(CallToolResponse::from(CallToolResult::error(vec![
                ContentBlock::text(format!(
                    "{tool} has to be confirmed by a person and this client cannot be asked (it did not declare elicitation), so nothing was done. A person can start the server with --confirm never to run it without being asked"
                )),
            ])));
        }
        let evidence = self.evidence(tool, &args);
        let Some(form) = self.form_for(tool, &args, evidence.as_deref()) else {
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
            return Some(CallToolResponse::from(CallToolResult::error(vec![
                ContentBlock::text(
                    "the call names no target the confirmation can ask about (the argument is missing, empty, of the wrong type or names nothing this server knows), so nothing was written or started",
                ),
            ])));
        };
        let stateless = context
            .protocol_version()
            .is_some_and(|v| !v.has_initialize());

        let verdict = if stateless {
            match request.request_state.as_deref() {
                None => {
                    let asked = self.confirmation_ask(tool, &args, client)?;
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
                    return Some(CallToolResponse::InputRequired(asked));
                }
                Some(state) => self.confirmation_resume(
                    tool,
                    &args,
                    client,
                    state,
                    request.input_responses.as_ref(),
                ),
            }
        } else {
            match context.peer.create_elicitation_with_timeout(form, Some(ASK_TIMEOUT)).await {
                Ok(answer) => self.confirmation_check(tool, &args, &answer).map(|()| {
                    self.approve(tool, &args, client, evidence.clone());
                }),
                Err(e) => Err(format!(
                    "the client did not answer the confirmation ({}), so nothing was written or started",
                    self.redactor.redact(&e.to_string())
                )),
            }
        };
        match verdict {
            Ok(()) => None,
            Err(why) => {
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
                Some(CallToolResponse::from(CallToolResult::error(vec![
                    ContentBlock::text(why),
                ])))
            }
        }
    }
}

impl Server {
    fn evidence(&self, tool: &str, args: &Value) -> Option<String> {
        match tool {
            "depot_lab_host" => self.lab_text(args),
            t if t.starts_with("extension_") => self.extension_evidence(t, args),
            _ => None,
        }
    }

    fn approve(
        &self,
        tool: &str,
        args: &Value,
        client: Option<&Implementation>,
        evidence: Option<String>,
    ) {
        let Some(evidence) = evidence else { return };
        let mut approved = self
            .confirm
            .approved
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        let now = Instant::now();
        approved.retain(|_, (at, _)| now.duration_since(*at) < self.confirm.config.ttl);
        approved.insert(binding(tool, args, client, None), (now, evidence));
    }

    pub(crate) fn approved(
        &self,
        tool: &str,
        args: &Value,
        client: Option<&Implementation>,
    ) -> Option<String> {
        self.confirm
            .approved
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .remove(&binding(tool, args, client, None))
            .map(|(_, evidence)| evidence)
    }
}
