pub const STAMP: &str = "the container did not stop; check bus";

pub fn is_stuck(since_ms: u64, now_ms: u64, grace_ms: u64) -> bool {
    now_ms.saturating_sub(since_ms) >= grace_ms
}
