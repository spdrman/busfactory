use busfactory_devq_core::journal_disk::WARN_P99_FSYNC_MS;
use busfactory_devq_core::{DevqError, ErrorCode};
use rusqlite::Connection;

pub const SLOW_WRITE_MS: f64 = WARN_P99_FSYNC_MS;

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
