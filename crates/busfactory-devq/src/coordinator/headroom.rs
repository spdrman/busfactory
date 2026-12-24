use super::{lock, Coordinator, LOAD_TTL_MS};

impl Coordinator {
    pub fn report_memory_available(&self, node: &str, bytes: u64) {
        lock(&self.mem_available).insert(node.to_string(), (bytes, self.clock.now_ms()));
    }

    pub(super) fn memory_available(&self, node: &str) -> Option<u64> {
        let now = self.clock.now_ms();
        lock(&self.mem_available)
            .get(node)
            .filter(|(_, at)| now.saturating_sub(*at) <= LOAD_TTL_MS)
            .map(|(bytes, _)| *bytes)
    }
}
