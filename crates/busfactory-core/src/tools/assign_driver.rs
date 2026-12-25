//! `assign_driver` (01 section 4.1): hand a task to a sub-driver. The model picks the driver from the
//! roster in the description; busfactory never routes by keyword (D-07).
//!
//! The call asks the orchestrator for a shift, queues it with `Command::AssignDriver`, and then either
//! answers at once with the shift id (background, the default) or waits for the child's result
//! (foreground).

use std::sync::Arc;

use busfactory_provider::ToolSpec;
use serde::Deserialize;
use serde_json::{json, Value};

use super::readonly::input;
use crate::driver::{Isolation, PermissionMode};
use crate::ids::{AccountName, DriverName, ShiftId};
use crate::msg::{Command, Msg};
use crate::orchestrator::{Orchestrator, Waited};
use crate::run::result;
use crate::tool::{Need, Tool, ToolCx, ToolError, ToolOutput};
use tokio::sync::oneshot;

pub struct AssignDriver {
    orch: Arc<Orchestrator>,
}

impl AssignDriver {
    pub fn new(orch: Arc<Orchestrator>) -> Self {
        Self { orch }
    }
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct AssignDriverInput {
    driver: DriverName,
    prompt: String,
    background: Option<bool>,
    #[serde(default)]
    isolation: Isolation,
    model: Option<String>,
    account: Option<String>,
}

#[async_trait::async_trait]
impl Tool for AssignDriver {
    fn name(&self) -> &'static str {
        "assign_driver"
    }

    fn spec(&self) -> ToolSpec {
        let roster = self.orch.roster();
        let mut description = String::from("Hand a task to a sub-driver. Roster:\n");
        description.push_str(&roster.text);
        if !roster.builtins.is_empty() {
            description.push_str("Built in:\n");
            for (name, line) in &roster.builtins {
                description.push_str(&format!("- {name}: {line}\n"));
            }
        }
        let drivers: Vec<&str> = roster.drivers.iter().map(|(a, _)| a.as_str()).collect();
        ToolSpec {
            name: "assign_driver".into(),
            description,
            schema: json!({"type":"object","required":["driver","prompt"],"additionalProperties":false,"properties":{
                "driver":{"type":"string","enum":drivers},
                "prompt":{"type":"string","minLength":1},
                "background":{"type":"boolean","default":true},
                "isolation":{"type":"string","enum":["none","worktree"]},
                "model":{"type":"string"},
                "account":{"type":"string"}}}),
        }
    }

    /// A worktree is a checkout the model can run commands in, so it asks like `bash` does
    /// (09 section 3): when the call asks for one, or the driver's definition does.
    fn needs_permission(&self, input: &Value, _: PermissionMode) -> Need {
        let asked = input.get("isolation").and_then(Value::as_str) == Some("worktree");
        let by_definition = input
            .get("driver")
            .and_then(Value::as_str)
            .is_some_and(|a| self.orch.roster().isolated.iter().any(|i| i.as_str() == a));
        if asked || by_definition {
            Need::Ask
        } else {
            Need::Never
        }
    }

    async fn call(&self, cx: &ToolCx, v: Value) -> Result<ToolOutput, ToolError> {
        let i: AssignDriverInput = input(v)?;
        if i.prompt.trim().is_empty() {
            return Err(ToolError::Invalid("`prompt` must not be empty".into()));
        }
        let roster = self.orch.roster();
        if !roster.drivers.iter().any(|(a, _)| *a == i.driver) {
            return Err(ToolError::Invalid(format!("no driver named {}", i.driver)));
        }
        // A definition with `background: true` forces background (01 section 4.3).
        let background = i.background.unwrap_or(true) || roster.forces_background(&i.driver);
        let json_out = |v: Value| ToolOutput {
            content: v.to_string(),
            ..Default::default()
        };

        let (shift, wait) = match self.orch.reserve(cx.shift, background) {
            Ok(reserved) => reserved,
            Err(error) => return Ok(json_out(json!({ "error": error }))),
        };
        let queued = Msg::Command(Command::AssignDriver {
            driver: i.driver,
            prompt: i.prompt,
            background,
            isolation: i.isolation,
            parent: Some(cx.shift),
            shift: Some(shift),
            model: i.model,
            account: i.account.map(|a| AccountName(a.into())),
        });
        queue_and_answer(&self.orch, cx, queued, shift, wait).await
    }
}

/// What `assign_driver`, `fork` and `resume_shift` do once they hold a shift id: queue the command, then
/// answer at once with the id (background) or when the shift's result arrives (foreground).
pub(super) async fn queue_and_answer(
    orch: &Orchestrator,
    cx: &ToolCx,
    queued: Msg,
    shift: ShiftId,
    wait: Option<oneshot::Receiver<Waited>>,
) -> Result<ToolOutput, ToolError> {
    let json_out = |v: Value| ToolOutput {
        content: v.to_string(),
        ..Default::default()
    };
    if cx.tx.send(queued).await.is_err() {
        return Err(ToolError::Cancelled);
    }
    let Some(wait) = wait else {
        return Ok(json_out(json!({ "shift_id": shift.to_string() })));
    };
    let waited = tokio::select! {
        biased;
        () = cx.cancel.cancelled() => {
            orch.cancel(shift);
            return Err(ToolError::Cancelled);
        }
        w = wait => w,
    };
    Ok(match waited {
        Ok(Waited::Done(r)) => ToolOutput {
            content: result::wrap(&r),
            ..Default::default()
        },
        Ok(Waited::Detached) => {
            json_out(json!({ "shift_id": shift.to_string(), "background": true }))
        }
        Err(_) => json_out(json!({ "error": "the orchestrator went away" })),
    })
}
