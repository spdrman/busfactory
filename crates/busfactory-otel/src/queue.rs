use std::time::Duration;

use serde_json::Value;

use crate::Destination;

pub struct Exporter;

impl Exporter {
    pub fn start(
        dest: Destination,
        depth: usize,
        say: impl Fn(&str) + Send + Sync + 'static,
    ) -> Self {
        let _ = (dest, depth, say);
        Exporter
    }

    pub fn send(&self, body: Value) -> bool {
        let _ = body;
        false
    }

    pub fn flush(&self, limit: Duration) -> bool {
        let _ = limit;
        true
    }
}
