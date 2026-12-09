//! One adapter per coding-agent CLI (#428). Discovery, observation and control are separate and
//! each is optional: a client that has no documented way for one of them leaves the default, and
//! the screens say so instead of guessing.

use std::path::{Path, PathBuf};

use busfactory_core::Redactor;

use crate::agents::{self, Session};
use crate::{control, hooks, Env};

/// Where a client's live events come from: the hooks file of its config and the events to ask for.
pub struct Observe {
    pub hooks_file: PathBuf,
    pub events: &'static [&'static str],
}

pub trait Client {
    /// The word the list, the audit log and the tap run directory use.
    fn name(&self) -> &'static str;

    /// The live sessions. `None`: this client has no way to be listed.
    fn discover(&self) -> Option<Result<Vec<Session>, String>> {
        None
    }

    /// `None`: there is nothing to watch.
    fn observe(&self) -> Option<Observe> {
        None
    }

    /// Guidance into a session, after `confirm` said yes to the exact text. `None`: the client has
    /// no documented way in.
    fn send(
        &self,
        _env: &Env,
        _session: &Session,
        _text: &str,
        _redactor: &Redactor,
        _now_ms: i64,
        _confirm: &mut dyn FnMut(&str) -> bool,
    ) -> Option<Result<String, String>> {
        None
    }
}

/// Claude Code: `claude agents --json`, `<config>/settings.json` hooks and the inbox socket.
pub struct Claude<'a> {
    pub config: &'a Path,
    /// The `claude agents --json` call, passed in so a test never needs the CLI.
    pub lister: &'a dyn Fn() -> Result<Vec<u8>, String>,
}

impl Client for Claude<'_> {
    fn name(&self) -> &'static str {
        "claude"
    }

    fn discover(&self) -> Option<Result<Vec<Session>, String>> {
        Some(
            (self.lister)()
                .and_then(|json| agents::parse_agents(&json))
                .map(|mut list| {
                    agents::merge_local(&mut list, &self.config.join("sessions"));
                    list
                }),
        )
    }

    fn observe(&self) -> Option<Observe> {
        Some(Observe {
            hooks_file: self.config.join("settings.json"),
            events: hooks::EVENTS,
        })
    }

    fn send(
        &self,
        env: &Env,
        session: &Session,
        text: &str,
        redactor: &Redactor,
        now_ms: i64,
        confirm: &mut dyn FnMut(&str) -> bool,
    ) -> Option<Result<String, String>> {
        Some(control::send(
            env, session, text, redactor, None, now_ms, confirm,
        ))
    }
}
