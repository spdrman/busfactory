use busfactory_devq_core::journal_disk::WARN_P99_FSYNC_MS;
use busfactory_devq_core::{DevqError, ErrorCode};
use rusqlite::Connection;

pub const SLOW_WRITE_MS: f64 = WARN_P99_FSYNC_MS;

#[derive(Default)]
pub struct WriteTimes {
    samples: Vec<(u64, f64)>,
}

impl WriteTimes {
    pub fn record(&mut self, _now_ms: u64, _ms: f64) {}

    pub fn p50(&self, _now_ms: u64) -> Option<f64> {
        None
    }

    pub fn p99(&self, _now_ms: u64) -> Option<f64> {
        None
    }
}

pub fn record_heartbeat(db: &Connection, now_ms: u64) -> Result<f64, DevqError> {
    let started = std::time::Instant::now();
    db.execute(
        "INSERT INTO meta (key, value) VALUES ('heartbeat_ms', ?1)
         ON CONFLICT(key) DO UPDATE SET value = excluded.value",
        [now_ms.to_string()],
    )
    .map_err(|e| DevqError::new(ErrorCode::Internal, format!("journal: {e}")))?;
    Ok(started.elapsed().as_secs_f64() * 1000.0)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::store;

    #[test]
    fn the_rolling_p99_follows_the_slow_writes_666() {
        let mut times = WriteTimes::default();
        for _ in 0..9 {
            times.record(1_000, 2.0);
        }
        times.record(1_000, 800.0);
        assert_eq!(times.p50(1_000), Some(2.0));
        assert_eq!(times.p99(1_000), Some(800.0));
    }

    #[test]
    fn old_writes_age_out_of_the_window_666() {
        let mut times = WriteTimes::default();
        times.record(1_000, 800.0);
        assert_eq!(times.p99(1_000 + 59_000), Some(800.0));
        assert_eq!(times.p99(1_000 + 61_000), None);
        assert_eq!(times.p50(1_000 + 61_000), None);
    }

    #[test]
    fn a_heartbeat_is_one_synced_write_and_says_how_long_it_took() {
        let dir = tempfile::tempdir().unwrap();
        let db = store::open(&dir.path().join("journal.sqlite"), "p").unwrap();
        let ms = record_heartbeat(&db, 1_000).unwrap();
        assert!((0.0..5_000.0).contains(&ms));
        record_heartbeat(&db, 2_000).unwrap();
        let stored: String = db
            .query_row(
                "SELECT value FROM meta WHERE key = 'heartbeat_ms'",
                [],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(stored, "2000");
    }
}
