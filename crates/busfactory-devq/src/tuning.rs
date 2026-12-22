use busfactory_devq_core::config::DevqConfig;
use busfactory_devq_core::tuning::{AttemptTimes, Knobs};
use busfactory_devq_core::DevqError;
use rusqlite::Connection;

pub const OUTAGE_GAP_MS: u64 = 30_000;
pub const PROPOSED_START_TIMEOUT_S: u64 = 600;

pub fn load_attempts(db: &Connection, since_ms: u64) -> Result<Vec<AttemptTimes>, DevqError> {
    let _ = (db, since_ms);
    todo!()
}

pub fn record_outage_on_start(db: &Connection, now_ms: u64) -> Result<Option<f64>, DevqError> {
    let _ = (db, now_ms);
    todo!()
}

pub fn load_outages(db: &Connection, since_ms: u64) -> Result<Vec<f64>, DevqError> {
    let _ = (db, since_ms);
    todo!()
}

pub fn knobs(config: &DevqConfig, attempts: &[AttemptTimes]) -> Knobs {
    let _ = (config, attempts);
    todo!()
}

pub fn warnings(db: &Connection, config: &DevqConfig, now_ms: u64) -> Result<Vec<String>, DevqError> {
    let _ = (db, config, now_ms);
    todo!()
}

pub fn render(days: u64, tuning: &busfactory_devq_core::tuning::Tuning) -> String {
    let _ = (days, tuning);
    todo!()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::store;
    use busfactory_devq_core::tuning::tune;
    use rusqlite::params;

    const DAY_MS: u64 = 86_400_000;

    fn journal() -> (tempfile::TempDir, Connection) {
        let dir = tempfile::tempdir().unwrap();
        let db = store::open(&dir.path().join("journal.sqlite"), "p").unwrap();
        (dir, db)
    }

    fn attempt(
        db: &Connection,
        n: u32,
        state: &str,
        created: u64,
        submitted: Option<u64>,
        running: Option<u64>,
        finished: Option<u64>,
        report_finished: Option<u64>,
        timeout: u64,
    ) {
        let (job, att) = (format!("job-{n}"), format!("att-{n}"));
        let request = format!(r#"{{"execution_timeout_seconds":{timeout},"profile":"rust"}}"#);
        db.execute(
            "INSERT INTO jobs (id, principal, idempotency_key, request, attempt_id, created_ms) VALUES (?1, 'ci', ?1, ?2, ?3, ?4)",
            params![job, request, att, created],
        )
        .unwrap();
        let report = report_finished.map(|ms| format!(r#"{{"finished_at_ms":{ms}}}"#));
        db.execute(
            "INSERT INTO attempts (id, job_id, number, state, created_ms, updated_ms, started_ms, finished_ms, report) VALUES (?1, ?2, 1, ?3, ?4, ?4, ?5, ?6, ?7)",
            params![att, job, state, created, running, finished, report],
        )
        .unwrap();
        for (state, at) in [("submitted", submitted), ("running", running)] {
            if let Some(at) = at {
                db.execute(
                    "INSERT INTO events (id, attempt_id, at_ms, state) VALUES (?1, ?2, ?3, ?4)",
                    params![format!("{att}-{state}"), att, at, state],
                )
                .unwrap();
            }
        }
    }

    #[test]
    fn durations_come_from_the_journal_for_attempts_that_ended() {
        let (_dir, db) = journal();
        attempt(&db, 1, "succeeded", 0, Some(10_000), Some(40_000), Some(140_000), Some(138_000), 1800);
        attempt(&db, 2, "timed_out", 1_000, Some(11_000), Some(41_000), Some(1_841_000), None, 1800);
        attempt(&db, 3, "queued", 2_000, None, None, None, None, 1800);
        let found = load_attempts(&db, 0).unwrap();
        assert_eq!(found.len(), 2);
        let first = &found[0];
        assert_eq!(first.profile, "rust");
        assert_eq!(first.queue_wait_s, 10.0);
        assert_eq!(first.to_running_s, Some(30.0));
        assert_eq!(first.run_s, Some(100.0));
        assert_eq!(first.report_latency_s, Some(2.0));
        assert_eq!(first.execution_timeout_s, 1800);
        assert!(!first.timed_out);
        let second = &found[1];
        assert_eq!(second.run_s, Some(1800.0));
        assert_eq!(second.report_latency_s, None);
        assert!(second.timed_out);
    }

    #[test]
    fn only_attempts_that_ended_inside_the_window_count() {
        let (_dir, db) = journal();
        attempt(&db, 1, "succeeded", 0, Some(1_000), Some(2_000), Some(3_000), None, 60);
        attempt(&db, 2, "succeeded", 0, Some(1_000), Some(2_000), Some(9_000), None, 60);
        assert_eq!(load_attempts(&db, 5_000).unwrap().len(), 1);
    }

    #[test]
    fn a_restart_after_a_silence_is_recorded_as_an_outage() {
        let (_dir, db) = journal();
        assert_eq!(record_outage_on_start(&db, 1_000_000).unwrap(), None);
        db.execute("INSERT INTO meta (key, value) VALUES ('heartbeat_ms', '1000000')", [])
            .unwrap();
        assert_eq!(record_outage_on_start(&db, 1_005_000).unwrap(), None);
        assert_eq!(record_outage_on_start(&db, 1_120_000).unwrap(), Some(120.0));
        assert_eq!(load_outages(&db, 0).unwrap(), [120.0]);
        assert!(load_outages(&db, 2_000_000).unwrap().is_empty());
    }

    #[test]
    fn knobs_read_the_config_and_the_profiles_seen() {
        let mut config = DevqConfig::default();
        config.server.report_grace_seconds = Some(21_600);
        let attempts = [AttemptTimes {
            profile: "rust".into(),
            queue_wait_s: 1.0,
            to_running_s: Some(1.0),
            run_s: Some(1.0),
            execution_timeout_s: 777,
            report_latency_s: None,
            timed_out: false,
        }];
        let k = knobs(&config, &attempts);
        assert_eq!(k.report_grace_s, 21_600);
        assert_eq!(k.start_timeout_s, PROPOSED_START_TIMEOUT_S);
        assert_eq!(k.queue_timeout_s, config.limits.queue_timeout_seconds);
        assert_eq!(k.execution_timeouts_s.len(), 1);
        assert_eq!(k.execution_timeouts_s[0].0, "rust");
        assert_eq!(knobs(&DevqConfig::default(), &[]).report_grace_s, 600);
    }

    #[test]
    fn doctor_warns_when_the_data_says_a_value_is_too_low() {
        let (_dir, db) = journal();
        for n in 1..=5 {
            let base = u64::from(n) * 1_000;
            attempt(&db, n, "succeeded", base, Some(base + 1_000), Some(base + 2_000), Some(base + 2_000 + 1_500_000), None, 600);
        }
        let found = warnings(&db, &DevqConfig::default(), 10 * DAY_MS).unwrap();
        assert!(found.is_empty(), "attempts older than the window do not count: {found:?}");
        let found = warnings(&db, &DevqConfig::default(), 1_600_000 + 3_000).unwrap();
        assert!(found.iter().any(|w| w.contains("execution_timeout rust") && w.contains("below")), "{found:?}");
        let _ = tune(&[], &[], &knobs(&DevqConfig::default(), &[]));
    }

    #[test]
    fn the_tune_text_names_every_knob_and_its_reason() {
        let (_dir, db) = journal();
        attempt(&db, 1, "succeeded", 0, Some(1_000), Some(2_000), Some(102_000), Some(101_000), 1800);
        let found = load_attempts(&db, 0).unwrap();
        let t = tune(&found, &[], &knobs(&DevqConfig::default(), &found));
        let text = render(7, &t);
        assert!(text.starts_with("last 7 days: 1 attempts"), "{text}");
        assert!(text.contains("report_grace"));
        assert!(text.contains("execution_timeout rust"));
        assert!(text.contains("p50"));
    }
}
