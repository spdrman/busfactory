use std::collections::HashMap;
use std::sync::Mutex;

use busfactory_devq_core::worker::NodeLoad;
use serde_json::Value;

#[derive(Default)]
pub struct HoldLog {
    open: Mutex<HashMap<String, (String, u64)>>,
}

impl HoldLog {
    pub fn observe(
        &self,
        node: &str,
        reason: Option<&str>,
        reading: Option<&NodeLoad>,
        now_ms: u64,
    ) -> Vec<(&'static str, String, Value)> {
        let cause = |reason: &str| {
            reason
                .trim_start_matches("waits for disk (")
                .split_whitespace()
                .next()
                .unwrap_or_default()
                .to_owned()
        };
        let detail = |reason: &str, held_ms: Option<u64>| {
            let mut detail = serde_json::to_value(reading).unwrap_or(Value::Null);
            detail["reason"] = reason.into();
            if let Some(held_ms) = held_ms {
                detail["held_ms"] = held_ms.into();
            }
            detail
        };
        let mut open = self.open.lock().unwrap_or_else(|e| e.into_inner());
        let mut changes = Vec::new();
        if let Some((was, since)) = open.get(node).cloned() {
            if reason.is_some_and(|now| cause(now) == cause(&was)) {
                return changes;
            }
            open.remove(node);
            changes.push((
                "hold_back_end",
                node.to_owned(),
                detail(&was, Some(now_ms.saturating_sub(since))),
            ));
        }
        if let Some(now) = reason {
            open.insert(node.to_owned(), (now.to_owned(), now_ms));
            changes.push(("hold_back_start", node.to_owned(), detail(now, None)));
        }
        changes
    }
}
