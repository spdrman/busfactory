use busfactory_depot_core::api::SeriesResponse;
use busfactory_depot_core::{DepotError, ErrorCode};

use super::Coordinator;

const TOUCHED_BY_ACCEPT: &str = "SELECT id FROM passengers WHERE created_ms >= ?1";
const TOUCHED_BY_START: &str = "SELECT ticket_id FROM trips WHERE started_ms >= ?1";
const TOUCHED_BY_FINISH: &str = "SELECT ticket_id FROM trips WHERE finished_ms >= ?1";
const LEGS: &str =
    "SELECT j.id, j.created_ms, COALESCE(json_extract(j.request, '$.profile'), 'default'),
        j.queue, t.created_ms, t.started_ms, t.state, COALESCE(t.finished_ms, t.updated_ms), t.gone,
        j.trip_id = t.id, t.reason
    FROM passengers j JOIN trips t ON t.ticket_id = j.id WHERE j.id = ?1 ORDER BY t.number";
const RUNS: &str = "SELECT a.finished_ms - a.started_ms, a.finished_ms, j.queue
    FROM trips a JOIN passengers j ON j.id = a.ticket_id
    WHERE a.started_ms IS NOT NULL AND a.finished_ms IS NOT NULL AND a.finished_ms >= ?1";
const PEAKS: &str = "SELECT json_extract(a.report, '$.peak_memory_bytes'),
        json_extract(j.request, '$.resources.memory_bytes')
    FROM trips a JOIN passengers j ON j.id = a.ticket_id
    WHERE a.report IS NOT NULL AND a.finished_ms >= ?1";
const CANCELLED: &str = "SELECT COUNT(*) FROM trips
    WHERE state = 'cancelled' AND started_ms IS NULL AND finished_ms >= ?1";
const OUTAGES: &str = "SELECT key, value FROM meta WHERE key >= 'outage:' AND key < 'outage;'";

impl Coordinator {
    pub fn sample(&self) -> Result<(), DepotError> {
        Ok(())
    }

    pub fn series(
        &self,
        _window: &str,
        _queue: Option<&str>,
    ) -> Result<SeriesResponse, DepotError> {
        Err(DepotError::new(
            ErrorCode::NotImplemented,
            "the series is not built yet",
        ))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_statement_the_tick_runs_names_an_index_on_a_journal_from_the_fixture_993() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("journal.sqlite");
        rusqlite::Connection::open(&path)
            .unwrap()
            .execute_batch(include_str!("../../tests/data/journal_100.sql"))
            .unwrap();
        let db = crate::store::open(&path, "home").unwrap();
        let statements = [
            TOUCHED_BY_ACCEPT,
            TOUCHED_BY_START,
            TOUCHED_BY_FINISH,
            LEGS,
            RUNS,
            PEAKS,
            CANCELLED,
            OUTAGES,
        ];
        for sql in statements {
            let mut explain = db.prepare(&format!("EXPLAIN QUERY PLAN {sql}")).unwrap();
            let params = vec![0i64; explain.parameter_count()];
            let plan: Vec<String> = explain
                .query_map(rusqlite::params_from_iter(params), |r| r.get(3))
                .unwrap()
                .map(Result::unwrap)
                .collect();
            assert!(!plan.is_empty(), "{sql}");
            for line in plan {
                assert!(
                    !line.starts_with("SCAN")
                        && (!line.starts_with("SEARCH") || line.contains("USING")),
                    "{sql}\n{line}"
                );
            }
        }
    }
}
