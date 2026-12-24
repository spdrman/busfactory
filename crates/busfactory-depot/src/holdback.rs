use std::collections::HashMap;
use std::sync::Mutex;

use busfactory_depot_core::worker::NodeLoad;
use serde_json::Value;

const QUIET_MS: u64 = 120_000;

struct Held {
    reason: String,
    reading: Value,
    since_ms: u64,
    last_ms: u64,
}

#[derive(Default)]
pub struct HoldLog {
    open: Mutex<HashMap<(String, String), Held>>,
}

impl HoldLog {
    pub fn observe(
        &self,
        node: &str,
        reason: Option<&str>,
        reading: Option<&NodeLoad>,
        now_ms: u64,
    ) -> Option<(&'static str, String, Value)> {
        let mut open = self.open.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(reading) = reading.and_then(|r| serde_json::to_value(r).ok()) {
            for held in open.iter_mut().filter(|((of, _), _)| of == node) {
                held.1.reading = reading.clone();
            }
        }
        let reason = reason?;
        let cause = reason
            .trim_start_matches("waits for disk (")
            .split_whitespace()
            .next()
            .unwrap_or_default()
            .to_owned();
        if let Some(held) = open.get_mut(&(node.to_owned(), cause.clone())) {
            held.last_ms = now_ms;
            return None;
        }
        let mut detail = serde_json::to_value(reading).unwrap_or(Value::Null);
        let held = Held {
            reason: reason.to_owned(),
            reading: detail.clone(),
            since_ms: now_ms,
            last_ms: now_ms,
        };
        open.insert((node.to_owned(), cause), held);
        detail["reason"] = reason.into();
        Some(("hold_back_start", node.to_owned(), detail))
    }

    pub fn ended(&self, now_ms: u64) -> Vec<(&'static str, String, Value)> {
        let mut open = self.open.lock().unwrap_or_else(|e| e.into_inner());
        let over: Vec<(String, String)> = open
            .iter()
            .filter(|(_, held)| now_ms.saturating_sub(held.last_ms) >= QUIET_MS)
            .map(|(key, _)| key.clone())
            .collect();
        over.into_iter()
            .filter_map(|key| {
                let held = open.remove(&key)?;
                let mut detail = held.reading;
                detail["reason"] = held.reason.into();
                detail["held_ms"] = held.last_ms.saturating_sub(held.since_ms).into();
                Some(("hold_back_end", key.0, detail))
            })
            .collect()
    }
}
