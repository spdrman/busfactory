//! Fork an open Claude Code session into a run busfactory owns (#429, of #348).
//!
//! It is always `--resume <id> --fork-session`: the CLI copies the history into a new session id,
//! so the open session is never written to. The run is the ordinary supervised one (`-p`, only
//! the user's settings, permission prompts answered by nobody, the prompt on stdin), it starts
//! only after a keyboard confirmation, and its audit row holds a hash of the prompt, not the text.

use std::ffi::OsString;
use std::path::PathBuf;

use busfactory_core::Redactor;
use busfactory_supervisor::claude::EXTENSION_ID;
use busfactory_supervisor::cli::{self, Probe, ProbeError, Request};
use busfactory_supervisor::{Launch, Limits};
use busfactory_trace::AttemptRef;
use serde_json::json;
use uuid::Uuid;

use crate::agents::Session;
use crate::{control, Env};

/// Checks that `session` can be forked by the CLI `probe` describes, asks `confirm` about the
/// exact (redacted) prompt, writes the audit row and returns what to hand to `supervise`, with
/// the ids of the new run. `child_env` is the whole environment of the CLI.
pub fn launch(
    env: &Env,
    session: &Session,
    prompt: &str,
    (exe, probe, child_env): (PathBuf, &Probe, Vec<(OsString, OsString)>),
    redactor: &Redactor,
    now_ms: i64,
    confirm: &mut dyn FnMut(&str) -> bool,
) -> Result<(Launch, AttemptRef), String> {
    // A plain id cannot be read as a flag, except for a leading dash.
    if !crate::tap::valid_id(&session.session_id) || session.session_id.starts_with('-') {
        return Err("not a plain session id".into());
    }
    let cwd = PathBuf::from(&session.cwd);
    if !cwd.is_absolute() || !cwd.is_dir() {
        return Err(
            "the session's directory is not there, so there is nowhere to run the fork".into(),
        );
    }
    for flag in ["--resume", "--fork-session"] {
        if !probe.flags.contains(flag) {
            return Err(ProbeError::MissingFlag(flag.into()).to_string());
        }
    }
    let mut args = cli::argv(
        probe,
        &Request {
            model: None,
            setting_sources: "user".into(),
            max_budget_usd: None,
            include_hook_events: false,
            forward_subagent_text: false,
            agents_json: None,
        },
    )
    .map_err(|e| e.to_string())?;
    args.extend(["--resume", &session.session_id, "--fork-session"].map(OsString::from));
    let clean = redactor.redact(control::plain_text(prompt)?);
    let asked = format!(
        "fork {} ({}) in {}: a new Claude Code session with its history, run by busfactory with your CLI's own sign-in (it may cost money). The open session is not touched, and anything that needs a permission is denied.\nprompt:\n{clean}",
        busfactory_trace::view::clean(&session.name, 40),
        busfactory_trace::view::clean(&session.session_id, 8),
        busfactory_trace::view::clean(&session.cwd, 160),
    );
    if !confirm(&asked) {
        return Err("not confirmed, nothing started".into());
    }
    let run = Uuid::now_v7();
    control::audit_append(
        &control::control_dir(env)?.join("audit.jsonl"),
        &json!({
            "ts_ms": now_ms, "via": "tap", "client": "claude", "session": session.session_id,
            "action": "fork", "outcome": "started", "run": run.to_string(),
            "sha256": busfactory_trace::sha256_hex(clean.as_bytes()),
        }),
    )?;
    Ok((
        Launch {
            exe,
            args,
            cwd,
            env: child_env,
            stdin: clean.into_owned().into_bytes(),
            limits: Limits::default(),
            helper: None,
        },
        AttemptRef {
            workflow_run_id: run,
            attempt_id: Uuid::now_v7(),
            parent_attempt_id: None,
            provider_extension: EXTENSION_ID.into(),
        },
    ))
}
