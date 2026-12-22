use busfactory_devq_core::DevqError;
use rusqlite::Connection;

pub fn record_heartbeat(db: &Connection, now_ms: u64) -> Result<f64, DevqError> {
    let _ = (db, now_ms);
    todo!()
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
        assert!(ms >= 0.0 && ms < 5_000.0);
        record_heartbeat(&db, 2_000).unwrap();
        let stored: String = db
            .query_row("SELECT value FROM meta WHERE key = 'heartbeat_ms'", [], |r| r.get(0))
            .unwrap();
        assert_eq!(stored, "2000");
    }
}
