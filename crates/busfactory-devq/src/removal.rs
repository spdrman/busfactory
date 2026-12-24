use crate::swarm::STOP_GRACE;

pub const STAMP: &str = "the container did not stop; check worker";

pub fn is_stuck(since_ms: u64, now_ms: u64) -> bool {
    now_ms.saturating_sub(since_ms) >= u64::try_from(STOP_GRACE.as_millis()).unwrap_or(u64::MAX)
}
