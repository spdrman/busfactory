//! Recorded replay (#314): the state of a run after its first `cursor` events, rebuilt from the
//! trace alone. It shows what was recorded and runs nothing. A fresh execution is a `rerun`, a new
//! run with its own provenance (#294 words it the same way).

use std::fs;
use std::io::Read;
use std::path::Path;

use busfactory_core::persist::fs::version_refusal;
use busfactory_core::route::manifest::JOURNEY_MANIFEST_VERSION;
use serde_json::Value;

use crate::compare::Known;
use crate::view::{clean, millis, open_regular};
use crate::{Projector, TraceEvent};

/// The most snapshots held. When there would be more, every other one goes and the distance
/// between them doubles, so a seek never replays more than `len / 8` events.
const MAX_SNAPSHOTS: usize = 16;
const FIRST_EVERY: usize = 500;
/// The shortest and longest wait between two frames of a playback.
const MIN_FRAME_MS: i64 = 100;
const MAX_FRAME_MS: i64 = 2000;

/// The indexed snapshots of one run. The events stay with the caller, in event id order.
pub struct Replay {
    every: usize,
    /// `snapshots[i]` is the projector after `(i + 1) * every` events.
    snapshots: Vec<Projector>,
    head: Projector,
    seen: usize,
}

impl Default for Replay {
    fn default() -> Self {
        Self {
            every: FIRST_EVERY,
            snapshots: Vec::new(),
            head: Projector::default(),
            seen: 0,
        }
    }
}

impl Replay {
    /// Indexes the events appended since the last call. `events` is the whole run so far.
    pub fn extend(&mut self, events: &[TraceEvent]) {
        for e in events.iter().skip(self.seen) {
            self.head.push(e);
            self.seen += 1;
            if self.seen % self.every == 0 {
                self.snapshots.push(self.head.clone());
                if self.snapshots.len() > MAX_SNAPSHOTS {
                    let mut i = 0;
                    self.snapshots.retain(|_| {
                        i += 1;
                        i % 2 == 0
                    });
                    self.every *= 2;
                }
            }
        }
    }

    pub fn snapshots(&self) -> usize {
        self.snapshots.len()
    }

    /// The projector after the first `cursor` events, from the nearest snapshot before it.
    pub fn at(&self, events: &[TraceEvent], cursor: usize) -> Projector {
        let cursor = cursor.min(events.len());
        let n = (cursor / self.every).min(self.snapshots.len());
        let mut p = n
            .checked_sub(1)
            .map_or_else(Projector::default, |i| self.snapshots[i].clone());
        for e in &events[n * self.every..cursor] {
            p.push(e);
        }
        p
    }

    /// The next frame of a playback from `cursor`: the cursor to show and how long to wait first.
    /// The wait is the recorded time between events divided by `speed`, held between
    /// 100 ms and 2 s; events closer together than a frame arrive together. `None` at the end.
    pub fn next_frame(
        &self,
        events: &[TraceEvent],
        cursor: usize,
        speed: u32,
    ) -> Option<(usize, u32)> {
        let speed = i64::from(speed.max(1));
        let time = |i: usize| millis(&events.get(i)?.observed_at);
        events.get(cursor)?;
        let shown = time(cursor.saturating_sub(1));
        let (from, first) = match (shown, time(cursor)) {
            (Some(a), Some(b)) => (a, b),
            _ => return Some((cursor + 1, MIN_FRAME_MS as u32)),
        };
        let until = first.max(from + MIN_FRAME_MS * speed);
        let mut next = cursor + 1;
        while time(next).is_some_and(|t| t <= until) {
            next += 1;
        }
        let wait = ((first - from) / speed).clamp(MIN_FRAME_MS, MAX_FRAME_MS);
        Some((next, wait as u32))
    }
}

/// What `journey-manifest.json` (#283) next to a trace says about where the run came from, one row per
/// fact and always in the same order. A fact nobody recorded is a gap with the reason.
pub fn provenance(dir: &Path) -> Vec<(String, Known<String>)> {
    const NAMES: [&str; 10] = [
        "execution",
        "route",
        "route_version",
        "plan_hash",
        "busfactory_version",
        "runtime_versions",
        "extension_versions",
        "host",
        "repository_revision",
        "environment",
    ];
    let path = dir.join("journey-manifest.json");
    let read = if fs::symlink_metadata(&path).is_err() {
        Err("no journey-manifest.json next to the trace".to_owned())
    } else {
        open_regular(&path)
            .and_then(|f| {
                let mut b = Vec::new();
                f.take(4 << 20).read_to_end(&mut b).map(|_| b)
            })
            .map_err(|e| format!("journey-manifest.json: {e}"))
            .and_then(|b| {
                serde_json::from_slice::<Value>(&b)
                    .map_err(|e| format!("journey-manifest.json is not JSON: {e}"))
            })
            .and_then(|m| {
                match version_refusal(
                    Path::new("journey-manifest.json"),
                    m["manifest_version"].as_u64().unwrap_or(0),
                    u64::from(JOURNEY_MANIFEST_VERSION),
                ) {
                    Some(said) => Err(said),
                    None => Ok(m),
                }
            })
    };
    let m = match read {
        Ok(m) => m,
        Err(why) => {
            let why = clean(&why, 200);
            return NAMES
                .iter()
                .map(|n| ((*n).to_owned(), Known::Gap(why.clone())))
                .collect();
        }
    };
    let absent = || Known::Gap("journey-manifest.json does not record it".to_owned());
    // The manifest words every fact as `value`, `unknown` or `not_applicable`.
    let fact = |v: &Value| -> Known<String> {
        if let Some(why) = v["unknown"].as_str() {
            Known::Gap(clean(why, 200))
        } else if let Some(why) = v["not_applicable"].as_str() {
            Known::Value(format!("not applicable: {}", clean(why, 200)))
        } else {
            match v.get("value").unwrap_or(v) {
                Value::String(s) => Known::Value(clean(s, 200)),
                Value::Number(n) => Known::Value(n.to_string()),
                _ => absent(),
            }
        }
    };
    // One field over every runtime; one unknown runtime makes the row a gap that names it.
    let per_runtime = |key: &str| -> Known<String> {
        let mut known = Vec::new();
        let mut holes = Vec::new();
        for r in m["runtimes"].as_array().into_iter().flatten() {
            let id = clean(r["id"].as_str().unwrap_or("(unnamed)"), 80);
            match fact(&r[key]) {
                Known::Value(v) => known.push(format!("{id} {v}")),
                Known::Gap(why) => holes.push(format!("{id}: {why}")),
            }
        }
        match (holes.is_empty(), known.is_empty()) {
            (false, _) => Known::Gap(holes.join("; ")),
            (true, false) => Known::Value(known.join(", ")),
            (true, true) => absent(),
        }
    };
    let execution = match fact(&m["execution"]["rerun_of"]) {
        Known::Value(v) if !v.starts_with("not applicable") => Known::Value(format!(
            "rerun of {v}: a new run, and its outcome may differ"
        )),
        Known::Value(_) => Known::Value("not a rerun".to_owned()),
        gap => gap,
    };
    let host = match (fact(&m["host"]["os"]), fact(&m["host"]["arch"])) {
        (Known::Value(os), Known::Value(arch)) => Known::Value(format!("{os} {arch}")),
        (Known::Gap(why), _) | (_, Known::Gap(why)) => Known::Gap(why),
    };
    let environment = match (
        m["environment"]["variable_names"].as_array(),
        m["environment"]["fingerprint"].as_str(),
    ) {
        (Some(names), Some(print)) => Known::Value(format!(
            "{} variables (names only), {}",
            names.len(),
            clean(print, 80)
        )),
        _ => absent(),
    };
    let values = [
        execution,
        fact(&m["route"]["name"]),
        fact(&m["route"]["revision"]),
        fact(&m["route"]["plan_hash"]),
        fact(&m["busfactory"]["version"]),
        per_runtime("version"),
        per_runtime("extension_version"),
        host,
        fact(&m["repository"]["base_commit"]),
        environment,
    ];
    NAMES.iter().map(|n| (*n).to_owned()).zip(values).collect()
}
