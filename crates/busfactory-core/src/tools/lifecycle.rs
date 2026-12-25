//! `fork`, `resume_shift` and `send_message` (01 sections 5.2 and 5.4): the lead's tools for
//! runs it started, or runs that already ended. All three go through the orchestrator, like
//! `assign_driver` does.

use std::sync::Arc;

use busfactory_provider::ToolSpec;
use serde::Deserialize;
use serde_json::{json, Value};

use super::assign_driver::queue_and_answer;
use super::readonly::input;
use crate::driver::PermissionMode;
use crate::msg::{Command, Msg};
use crate::orchestrator::Orchestrator;
use crate::tool::{Need, Tool, ToolCx, ToolError, ToolOutput};

fn json_out(v: Value) -> ToolOutput {
    ToolOutput {
        content: v.to_string(),
        ..Default::default()
    }
}

/// Starts a shift that inherits this shift's whole conversation. It works in the background and
/// its result comes back as a message, like a background `assign_driver`.
pub struct Fork {
    orch: Arc<Orchestrator>,
}

impl Fork {
    pub fn new(orch: Arc<Orchestrator>) -> Self {
        Self { orch }
    }
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct ForkInput {
    prompt: String,
}

#[async_trait::async_trait]
impl Tool for Fork {
    fn name(&self) -> &'static str {
        "fork"
    }

    fn spec(&self) -> ToolSpec {
        ToolSpec {
            name: "fork".into(),
            description: "Start a copy of yourself that has read everything you have read so far \
                and does `prompt`. It works in the background; its calls stay out of your \
                conversation and only its result comes back, as a message. A fork cannot fork."
                .into(),
            schema: json!({"type":"object","required":["prompt"],"additionalProperties":false,"properties":{
                "prompt":{"type":"string","minLength":1}}}),
        }
    }

    fn needs_permission(&self, _: &Value, _: PermissionMode) -> Need {
        Need::Never
    }

    async fn call(&self, cx: &ToolCx, v: Value) -> Result<ToolOutput, ToolError> {
        let i: ForkInput = input(v)?;
        if i.prompt.trim().is_empty() {
            return Err(ToolError::Invalid("`prompt` must not be empty".into()));
        }
        let (shift, wait) = match self.orch.reserve(cx.shift, true) {
            Ok(reserved) => reserved,
            Err(error) => return Ok(json_out(json!({ "error": error }))),
        };
        let queued = Msg::Command(Command::Fork {
            prompt: i.prompt,
            parent: Some(cx.shift),
            shift: Some(shift),
        });
        queue_and_answer(&self.orch, cx, queued, shift, wait).await
    }
}

/// Continues a shift that ended, by id or by driver name, with a new message.
pub struct ResumeShift {
    orch: Arc<Orchestrator>,
}

impl ResumeShift {
    pub fn new(orch: Arc<Orchestrator>) -> Self {
        Self { orch }
    }
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct ResumeInput {
    shift: String,
    message: String,
    background: Option<bool>,
}

#[async_trait::async_trait]
impl Tool for ResumeShift {
    fn name(&self) -> &'static str {
        "resume_shift"
    }

    fn spec(&self) -> ToolSpec {
        ToolSpec {
            name: "resume_shift".into(),
            description: "Continue a shift that has ended (often one that stopped at its turn or \
                token limit) with a new message. It keeps its conversation, definition, tools \
                and account. `run` is a shift id, or a driver name for the latest shift of that driver."
                .into(),
            schema: json!({"type":"object","required":["shift","message"],"additionalProperties":false,"properties":{
                "shift":{"type":"string"},
                "message":{"type":"string","minLength":1},
                "background":{"type":"boolean","default":true}}}),
        }
    }

    fn needs_permission(&self, _: &Value, _: PermissionMode) -> Need {
        Need::Never
    }

    async fn call(&self, cx: &ToolCx, v: Value) -> Result<ToolOutput, ToolError> {
        let i: ResumeInput = input(v)?;
        if i.message.trim().is_empty() {
            return Err(ToolError::Invalid("`message` must not be empty".into()));
        }
        let target = self.orch.resolve(&i.shift).map_err(ToolError::Invalid)?;
        if self.orch.is_live(target) {
            return Err(ToolError::Invalid(format!(
                "shift {target} is still going; use send_message to talk to it"
            )));
        }
        let background = i.background.unwrap_or(true);
        let (shift, wait) = match self.orch.reserve_as(cx.shift, background, Some(target)) {
            Ok(reserved) => reserved,
            Err(error) => return Ok(json_out(json!({ "error": error }))),
        };
        let queued = Msg::Command(Command::Resume {
            shift,
            message: i.message,
            parent: Some(cx.shift),
        });
        queue_and_answer(&self.orch, cx, queued, shift, wait).await
    }
}

/// Queues a message for a shift that is still going.
pub struct SendMessage {
    orch: Arc<Orchestrator>,
}

impl SendMessage {
    pub fn new(orch: Arc<Orchestrator>) -> Self {
        Self { orch }
    }
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct SendInput {
    shift: String,
    text: String,
}

#[async_trait::async_trait]
impl Tool for SendMessage {
    fn name(&self) -> &'static str {
        "send_message"
    }

    fn spec(&self) -> ToolSpec {
        ToolSpec {
            name: "send_message".into(),
            description: "Send a message to a shift that is still going. It reads it at the start \
                of its next turn. For a shift that has ended, use resume_shift."
                .into(),
            schema: json!({"type":"object","required":["shift","text"],"additionalProperties":false,"properties":{
                "shift":{"type":"string"},
                "text":{"type":"string","minLength":1}}}),
        }
    }

    fn needs_permission(&self, _: &Value, _: PermissionMode) -> Need {
        Need::Never
    }

    async fn call(&self, _: &ToolCx, v: Value) -> Result<ToolOutput, ToolError> {
        let i: SendInput = input(v)?;
        if i.text.trim().is_empty() {
            return Err(ToolError::Invalid("`text` must not be empty".into()));
        }
        let shift = self.orch.resolve(&i.shift).map_err(ToolError::Invalid)?;
        self.orch
            .message(shift, i.text)
            .map_err(ToolError::Invalid)?;
        Ok(json_out(
            json!({ "queued": true, "shift_id": shift.to_string() }),
        ))
    }
}
