//! What one client may ask of the server: how many calls a minute, and how big a call.

use std::time::Instant;

/// Tool calls per minute, per process (the epic's security model).
pub const CALLS_PER_MINUTE: u32 = 60;

/// The most bytes of arguments one call may carry.
pub const MAX_ARGS_BYTES: usize = 256 * 1024;

/// Writes per minute, per process (`route_create` and `route_update` share the bucket).
pub const WRITES_PER_MINUTE: u32 = 10;

/// Run starts per minute, per process.
pub const RUNS_PER_MINUTE: u32 = 5;

/// The longest text a live-session tool sends (a prompt, a command line), like a written route.
pub const SESSION_TEXT_MAX: usize = 64 * 1024;

/// The most bytes of text one read tool puts in an answer (a replay, an export), cut with a note.
pub const READ_TEXT_MAX_BYTES: usize = 64 * 1024;

/// The most rows (log lines, recorded events) one read tool puts in an answer.
pub const READ_ROWS_MAX: usize = 1000;

/// The longest the validation children and the eval child may run.
pub const CHILD_READ_SECS: u64 = 60;
pub const EVAL_WALL_SECS: u64 = 600;

/// Calls that change a live session (send, command, cancel, permission) per minute, per process.
pub const SESSION_CHANGES_PER_MINUTE: u32 = 10;

/// A token bucket: `per_minute` tokens, refilled evenly. The caller says what time it is, so a
/// test can move the clock without sleeping.
pub struct RateLimiter {
    per_minute: u32,
    tokens: f64,
    at: Instant,
}

impl RateLimiter {
    pub fn new(per_minute: u32, now: Instant) -> Self {
        Self {
            per_minute,
            tokens: f64::from(per_minute),
            at: now,
        }
    }

    /// Takes a token, or says in how many whole seconds there will be one.
    pub fn take(&mut self, now: Instant) -> Result<(), u64> {
        let per_second = f64::from(self.per_minute) / 60.0;
        let elapsed = now.saturating_duration_since(self.at).as_secs_f64();
        self.at = self.at.max(now);
        self.tokens = (self.tokens + elapsed * per_second).min(f64::from(self.per_minute));
        if self.tokens >= 1.0 {
            self.tokens -= 1.0;
            return Ok(());
        }
        Err(((1.0 - self.tokens) / per_second).ceil().max(1.0) as u64)
    }
}
