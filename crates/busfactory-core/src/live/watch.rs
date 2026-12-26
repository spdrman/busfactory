use serde::{Deserialize, Serialize};
use serde_json::Value;
use uuid::Uuid;

use super::host::delivered;

#[derive(Clone, PartialEq, Eq, Debug, Serialize, Deserialize)]
#[serde(tag = "on", rename_all = "snake_case")]
pub enum Wait {
    Startup,
    Permission {
        tool: Option<String>,
        subagent: Option<String>,
    },
    Question,
}

#[derive(Clone, PartialEq, Eq, Debug, Serialize, Deserialize)]
#[serde(tag = "end", rename_all = "snake_case")]
pub enum CliEnd {
    Exited { code: i32 },
    Signalled { signal: i32 },
    Stopped,
    Lost,
}

#[derive(Clone, PartialEq, Eq, Debug, Serialize, Deserialize)]
#[serde(tag = "state", rename_all = "snake_case")]
pub enum CliState {
    Starting,
    Idle,
    Working,
    Waiting { wait: Wait },
    Ended { end: CliEnd },
}

#[derive(Clone, PartialEq, Debug, Default, Serialize, Deserialize)]
pub struct Usage {
    pub input_tokens: u64,
    pub output_tokens: u64,
    pub cache_read_tokens: u64,
    pub cache_write_tokens: u64,
    pub estimated_cost_usd: Option<f64>,
}

#[derive(Clone, PartialEq, Debug, Serialize, Deserialize)]
#[serde(tag = "event", rename_all = "snake_case")]
pub enum CliEvent {
    State { state: CliState },
    PromptSeen { delivery: Uuid },
    TurnEnded { failed: Option<String> },
    Session { session: Uuid },
    Usage { usage: Usage },
}

#[derive(Clone, PartialEq, Eq, Debug)]
pub enum HookKind {
    SessionStarted,
    SessionEnded,
    Prompt { delivery: Option<Uuid> },
    ToolEnded { tool: String },
    PermissionAsked { tool: String },
    StillAsking,
    QuestionAsked,
    TurnEnded { background: bool },
    TurnFailed { error: String },
    Interrupted,
    Other,
}

#[derive(Clone, PartialEq, Eq, Debug)]
pub struct Hook {
    pub session: Uuid,
    pub subagent: Option<String>,
    pub kind: HookKind,
}

impl Hook {
    pub fn parse(line: &[u8]) -> Result<Self, String> {
        let v: Value = serde_json::from_slice(line).map_err(|e| format!("hook event: {e}"))?;
        let text = |key: &str| v[key].as_str().map(str::to_owned);
        let session = v["session_id"]
            .as_str()
            .and_then(|s| Uuid::parse_str(s).ok())
            .ok_or("hook event: no session_id")?;
        let name = v["hook_event_name"]
            .as_str()
            .ok_or("hook event: no hook_event_name")?;
        let tool = || text("tool_name").unwrap_or_default();
        let busy = |key: &str| v[key].as_array().is_some_and(|a| !a.is_empty());
        let kind = match name {
            "SessionStart" if v["source"] != "compact" => HookKind::SessionStarted,
            "SessionEnd" => HookKind::SessionEnded,
            "UserPromptSubmit" => HookKind::Prompt {
                delivery: v["prompt"].as_str().and_then(delivered),
            },
            "PostToolUse" | "PostToolUseFailure" | "PermissionDenied" => {
                HookKind::ToolEnded { tool: tool() }
            }
            "PermissionRequest" => HookKind::PermissionAsked { tool: tool() },
            "Notification" => match v["notification_type"].as_str() {
                Some("permission_prompt") => HookKind::StillAsking,
                Some("elicitation_dialog" | "elicitation_url_dialog") => HookKind::QuestionAsked,
                Some("idle_prompt") => HookKind::TurnEnded { background: false },
                _ => HookKind::Other,
            },
            "Stop" => HookKind::TurnEnded {
                background: busy("background_tasks") || busy("session_crons"),
            },
            "StopFailure" => HookKind::TurnFailed {
                error: text("error").unwrap_or_else(|| "unknown".to_owned()),
            },
            "Interrupt" => HookKind::Interrupted,
            _ => HookKind::Other,
        };
        Ok(Self {
            session,
            subagent: text("agent_id"),
            kind,
        })
    }
}

#[derive(Clone, PartialEq, Eq, Debug)]
pub enum Signal {
    Hook(Hook),
    PersonTyped,
    StartupOverdue,
    Ended(CliEnd),
}

#[derive(Clone, Debug)]
pub struct Watch {
    state: CliState,
    session: Uuid,
    asked: Option<Wait>,
}

impl Watch {
    pub fn new(session: Uuid) -> Self {
        Self {
            state: CliState::Starting,
            session,
            asked: None,
        }
    }

    pub fn state(&self) -> &CliState {
        &self.state
    }

    pub fn apply(&mut self, signal: Signal) -> Vec<CliEvent> {
        let mut out = Vec::new();
        if matches!(self.state, CliState::Ended { .. }) {
            return out;
        }
        let answering = matches!(
            self.state,
            CliState::Waiting {
                wait: Wait::Permission { .. } | Wait::Question
            }
        );
        let next = match signal {
            Signal::Ended(end) => Some(CliState::Ended { end }),
            Signal::StartupOverdue => {
                (self.state == CliState::Starting).then_some(CliState::Waiting {
                    wait: Wait::Startup,
                })
            }
            Signal::PersonTyped => answering.then_some(CliState::Working),
            Signal::Hook(hook) => self.hook(hook, &mut out),
        };
        if let Some(state) = next.filter(|n| *n != self.state) {
            self.state = state.clone();
            out.push(CliEvent::State { state });
        }
        out
    }

    fn hook(&mut self, hook: Hook, out: &mut Vec<CliEvent>) -> Option<CliState> {
        let Hook {
            session,
            subagent,
            kind,
        } = hook;
        if kind == HookKind::SessionStarted {
            self.asked = None;
            if session != self.session {
                self.session = session;
                out.push(CliEvent::Session { session });
            }
            return Some(CliState::Idle);
        }
        let not_ready = matches!(
            self.state,
            CliState::Starting
                | CliState::Waiting {
                    wait: Wait::Startup
                }
        );
        if session != self.session || not_ready {
            return None;
        }
        let failed = match kind {
            HookKind::PermissionAsked { tool } => {
                let wait = Wait::Permission {
                    tool: Some(tool),
                    subagent,
                };
                self.asked = Some(wait.clone());
                return Some(CliState::Waiting { wait });
            }
            HookKind::StillAsking => {
                let wait = self.asked.clone().unwrap_or(Wait::Permission {
                    tool: None,
                    subagent: None,
                });
                return Some(CliState::Waiting { wait });
            }
            HookKind::QuestionAsked => {
                return Some(CliState::Waiting {
                    wait: Wait::Question,
                })
            }
            HookKind::ToolEnded { tool } => {
                let ended = Wait::Permission {
                    tool: Some(tool),
                    subagent,
                };
                self.asked.take_if(|asked| *asked == ended);
                let waited = self.state == CliState::Waiting { wait: ended };
                return waited.then_some(CliState::Working);
            }
            _ if subagent.is_some() => return None,
            HookKind::Prompt { delivery } => {
                self.asked = None;
                out.extend(delivery.map(|delivery| CliEvent::PromptSeen { delivery }));
                return Some(CliState::Working);
            }
            HookKind::SessionEnded => return Some(CliState::Starting),
            HookKind::TurnEnded { background: true }
            | HookKind::Other
            | HookKind::SessionStarted => return None,
            HookKind::TurnEnded { background: false } => None,
            HookKind::TurnFailed { error } => Some(error),
            HookKind::Interrupted => Some("interrupted".to_owned()),
        };
        self.asked = None;
        if self.state != CliState::Idle {
            out.push(CliEvent::TurnEnded { failed });
        }
        Some(CliState::Idle)
    }
}
