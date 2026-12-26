use std::collections::HashMap;
use std::io::{Read, Seek, SeekFrom};
use std::path::PathBuf;

use busfactory_core::live::{transcript, Usage};
use serde_json::Value;
use uuid::Uuid;

const READ_MAX: u64 = 16 * 1024 * 1024;

pub(super) struct Meter {
    claude_home: PathBuf,
    cwd: PathBuf,
    read: HashMap<Uuid, u64>,
    cost: HashMap<Uuid, f64>,
    messages: HashMap<String, [u64; 4]>,
}

impl Meter {
    pub(super) fn new(claude_home: PathBuf, cwd: PathBuf) -> Self {
        Self {
            claude_home,
            cwd,
            read: HashMap::new(),
            cost: HashMap::new(),
            messages: HashMap::new(),
        }
    }

    pub(super) fn heard(&mut self, line: &Value) -> Option<Usage> {
        let session = Uuid::parse_str(line["session_id"].as_str()?).ok()?;
        if let Some(cost) = line["cost"]["total_cost_usd"]
            .as_f64()
            .filter(|c| c.is_finite() && *c >= 0.0)
        {
            self.cost.insert(session, cost);
        }
        self.read(session);
        if self.cost.is_empty() && self.messages.is_empty() {
            return None;
        }
        let sum = |at: usize| self.messages.values().map(|m| m[at]).sum();
        Some(Usage {
            input_tokens: sum(0),
            output_tokens: sum(1),
            cache_read_tokens: sum(2),
            cache_write_tokens: sum(3),
            estimated_cost_usd: (!self.cost.is_empty()).then(|| self.cost.values().sum()),
        })
    }

    fn read(&mut self, session: Uuid) -> Option<()> {
        let path = transcript(&self.claude_home, &self.cwd, session);
        if !std::fs::symlink_metadata(&path).ok()?.is_file() {
            return None;
        }
        let mut file = std::fs::File::open(path).ok()?;
        let from = self.read.entry(session).or_default();
        file.seek(SeekFrom::Start(*from)).ok()?;
        let mut bytes = Vec::new();
        file.take(READ_MAX).read_to_end(&mut bytes).ok()?;
        let whole = bytes.iter().rposition(|b| *b == b'\n')? + 1;
        *from += whole as u64;
        for line in bytes[..whole].split(|b| *b == b'\n') {
            let Ok(entry) = serde_json::from_slice::<Value>(line) else {
                continue;
            };
            let (Some(id), Some(usage)) = (
                entry["message"]["id"].as_str(),
                entry["message"]["usage"].as_object(),
            ) else {
                continue;
            };
            let count = |key: &str| usage.get(key).and_then(Value::as_u64).unwrap_or(0);
            self.messages.insert(
                id.to_owned(),
                [
                    count("input_tokens"),
                    count("output_tokens"),
                    count("cache_read_input_tokens"),
                    count("cache_creation_input_tokens"),
                ],
            );
        }
        Some(())
    }
}
