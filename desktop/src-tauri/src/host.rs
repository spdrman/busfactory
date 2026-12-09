//! What the commands work on, apart from Tauri so tests can drive it.

use std::ffi::OsString;
use std::fs;
use std::io::{self, Write};
use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use busfactory_bridge::Bridge;
use serde::{Deserialize, Serialize};

use crate::artifacts::{self, Action};

/// Where a request reads from.
#[derive(Deserialize, Clone, Copy, Debug, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum Source {
    /// The runs busfactory recorded on this machine.
    Runs,
    /// The replay of the compiled-in capture. The UI labels it on every view.
    Fixture,
}

/// The replay that was started, with what the banner says about it.
#[derive(Serialize, Clone, Debug)]
pub struct Replay {
    pub run: String,
    pub label: &'static str,
    pub capture: &'static str,
    pub cli_version: &'static str,
}

pub struct Host {
    runs: Mutex<Bridge>,
    fixture: Mutex<Bridge>,
    fixture_root: PathBuf,
    /// Counts replays; a writer stops when a later one starts.
    replay: Arc<AtomicU64>,
}

impl Host {
    pub fn new(runs_root: PathBuf, fixture_root: PathBuf) -> Self {
        Self {
            runs: Mutex::new(Bridge::new(runs_root)),
            fixture: Mutex::new(Bridge::new(&fixture_root)),
            fixture_root,
            replay: Arc::default(),
        }
    }

    pub fn answer(&self, source: Source, request: &str) -> String {
        let bridge = match source {
            Source::Runs => &self.runs,
            Source::Fixture => &self.fixture,
        };
        bridge
            .lock()
            // A panic in an earlier request leaves only a cache behind, which is safe to reuse.
            .unwrap_or_else(|p| p.into_inner())
            .handle_json(request)
    }

    /// What to run to reveal or open the artifact `event_id` of `run` names.
    pub fn artifact(
        &self,
        source: Source,
        run: &str,
        event_id: &str,
        action: Action,
        confirmed: bool,
    ) -> Result<(&'static str, Vec<OsString>), String> {
        let bridge = match source {
            Source::Runs => &self.runs,
            Source::Fixture => &self.fixture,
        };
        let (dir, name, kept) = bridge
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .artifact(run, event_id)
            .map_err(|e| e.message)?;
        artifacts::plan(&dir, name.as_deref(), kept.as_deref(), action, confirmed)
    }

    /// Writes the capture into a new run directory, one event every `pace`.
    pub fn start_fixture(&self, pace: Duration) -> io::Result<Replay> {
        // Compiled in, so there is no path for the webview to abuse.
        let events = include_str!("../../../fixtures/claude-code/traces-284/07-deleg/events.jsonl");
        let mine = self.replay.fetch_add(1, Ordering::SeqCst) + 1;
        let run = format!("fixture-07-deleg-{}-{mine}", std::process::id());
        // Earlier replays are this app's own scratch copies.
        for old in fs::read_dir(&self.fixture_root)
            .into_iter()
            .flatten()
            .flatten()
        {
            if old.file_name().to_string_lossy().starts_with("fixture-") {
                let _ = fs::remove_dir_all(old.path());
            }
        }
        let dir = self.fixture_root.join(&run);
        fs::create_dir_all(&dir)?;
        let mut file = fs::File::create(dir.join("events.jsonl"))?;
        let mut lines = events.split_inclusive('\n');
        if let Some(first) = lines.next() {
            file.write_all(first.as_bytes())?;
        }
        let latest = Arc::clone(&self.replay);
        std::thread::spawn(move || {
            for line in lines {
                std::thread::sleep(pace);
                if latest.load(Ordering::SeqCst) != mine || file.write_all(line.as_bytes()).is_err()
                {
                    return;
                }
            }
        });
        Ok(Replay {
            run,
            label: "Recorded fixture, not a live run",
            capture: "fixtures/claude-code/traces-284/07-deleg (A1.1, 2026-11-14)",
            cli_version: "2.1.311",
        })
    }
}
