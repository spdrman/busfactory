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

use busfactory_core::driver::{DriverDef, Role};
use busfactory_core::mcp_tools::{by_name, Confirmation, Cost};
use busfactory_core::route;
use busfactory_core::route::cost_words::{stops_once, CostOf};
use busfactory_core::tools::effective_tools;

use crate::Server;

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
        }
    }
}

/// The bytes a state is bound to: tool, arguments (keys sorted, so their order on the wire does
/// not matter) and who is calling. They are mixed into the tag and not stored in it.
fn binding(tool: &str, args: &Value, client: Option<&Implementation>) -> Vec<u8> {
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
        "busfactory-mcp-confirm\u{0}{tool}\u{0}{}\u{0}{who}",
        sorted(args)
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
        if !self.confirm.config.elicit || !gated(tool) {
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
            false if crate::cmd::changes(tool) => {
                ("Name", "Type the name shown above again to confirm.")
            }
            false if tool == "driver_run" => (
                "Driver name",
                "Type the name of the driver again to confirm.",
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
            t if crate::cmd::changes(t) => format!("Confirm: run {t} on this project ({name})."),
            "route_update" => format!("Confirm: overwrite the route {name}."),
            _ => format!("Confirm: create the route {name}."),
        };
        Some(ElicitRequestParams::FormElicitationParams {
            meta: None,
            message: self.redactor.redact(&message).into_owned(),
            requested_schema: schema,
        })
    }

    /// What the form asks the user to retype: the route's name, or the last eight characters
    /// (the random part) of the live session's id.
    fn confirmation_target(&self, tool: &str, args: &Value) -> Option<String> {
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
                false if crate::cmd::changes(tool) => "the name typed in the confirmation is not the one asked for, so nothing was started".into(),
                false if tool == "driver_run" => "the name typed in the confirmation is not the driver's name, so nothing was started".into(),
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
        let form = self.confirmation_form(tool, args)?;
        let bound = binding(tool, args, client);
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
    ) -> Result<Option<f64>, String> {
        let nonce = self
            .confirm
            .codec
            .open_with(state, &binding(tool, args, client))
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
        self.confirmation_check(tool, args, &answer)
    }

    pub(crate) async fn confirm(
        &self,
        request: &CallToolRequestParams,
        context: &RequestContext<RoleServer>,
        client: Option<&Implementation>,
        addr: Option<SocketAddr>,
    ) -> Result<Option<f64>, CallToolResponse> {
        let tool = request.name.as_ref();
        if !self.confirm.config.elicit
            || !gated(tool)
            || !self
                .shared
                .tools_for(self.who(client))
                .iter()
                .any(|t| t.name == tool)
        {
            return Ok(None);
        }
        let declared = context.client_capabilities().and_then(|c| c.elicitation);
        if !declared.is_some_and(|e| e.form.is_some() || e.url.is_none()) {
            return Ok(None);
        }
        let args = request.arguments.clone().map_or(Value::Null, Value::Object);
        let started = Instant::now();
        let Some(form) = self.confirmation_form(tool, &args) else {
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
            return Err(CallToolResponse::from(CallToolResult::error(vec![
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
                    let Some(asked) = self.confirmation_ask(tool, &args, client) else {
                        return Ok(None);
                    };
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
                    return Err(CallToolResponse::InputRequired(asked));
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
                Ok(answer) => self.confirmation_check(tool, &args, &answer),
                Err(e) => Err(format!(
                    "the client did not answer the confirmation ({}), so nothing was written or started",
                    self.redactor.redact(&e.to_string())
                )),
            }
        };
        verdict.map_err(|why| {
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
            CallToolResponse::from(CallToolResult::error(vec![ContentBlock::text(why)]))
        })
    }
}
