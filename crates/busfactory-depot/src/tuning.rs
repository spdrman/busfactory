use busfactory_depot_core::config::{discover, DepotConfig};
use busfactory_depot_core::outcome::exit;
use busfactory_depot_core::run_times::{RunSpread, MIN_SAMPLES};
use busfactory_depot_core::stats::percentile;
use busfactory_depot_core::tuning::{tune, Knobs, Spread, TripTimes, Tuning};
use busfactory_depot_core::{DepotError, ErrorCode};
use rusqlite::Connection;

use crate::store::{finished_runs, internal, FinishedRun};

pub const OUTAGE_GAP_MS: u64 = 90_000;
pub const PROPOSED_START_TIMEOUT_S: u64 = 600;
const DAY_MS: u64 = 86_400_000;
const OUTAGE_PREFIX: &str = "outage:";

fn first_event(db: &Connection, trip: &str, states: &[&str]) -> Result<Option<u64>, DepotError> {
    let list = states
        .iter()
        .map(|s| format!("'{s}'"))
        .collect::<Vec<_>>()
        .join(", ");
    db.query_row(
        &format!("SELECT MIN(at_ms) FROM events WHERE trip_id = ?1 AND state IN ({list})"),
        [trip],
        |r| r.get::<_, Option<i64>>(0),
    )
    .map(|ms| ms.map(|ms| ms as u64))
    .map_err(internal)
}

pub fn load_trips(db: &Connection, since_ms: u64) -> Result<Vec<TripTimes>, DepotError> {
    let mut statement = db
        .prepare(
            "SELECT a.id, a.state, a.created_ms, a.started_ms, a.finished_ms, a.report, j.request
             FROM trips a JOIN passengers j ON j.id = a.ticket_id
             WHERE a.finished_ms IS NOT NULL AND a.finished_ms >= ?1
             ORDER BY a.created_ms, a.id",
        )
        .map_err(internal)?;
    let rows = statement
        .query_map([since_ms as i64], |r| {
            Ok((
                r.get::<_, String>(0)?,
                r.get::<_, String>(1)?,
                r.get::<_, i64>(2)? as u64,
                r.get::<_, Option<i64>>(3)?.map(|v| v as u64),
                r.get::<_, i64>(4)? as u64,
                r.get::<_, Option<String>>(5)?,
                r.get::<_, String>(6)?,
            ))
        })
        .map_err(internal)?;
    let mut found = Vec::new();
    for row in rows {
        let (id, state, created, started, finished, report, request) = row.map_err(internal)?;
        let seconds = |from: u64, to: u64| to.saturating_sub(from) as f64 / 1000.0;
        let submitted = first_event(db, &id, &["submitted", "pending_capacity", "starting"])?;
        let running = first_event(db, &id, &["running"])?;
        let request: serde_json::Value = serde_json::from_str(&request).map_err(internal)?;
        let reported = report
            .and_then(|text| serde_json::from_str::<serde_json::Value>(&text).ok())
            .and_then(|report| report["finished_at_ms"].as_u64());
        found.push(TripTimes {
            profile: request["profile"].as_str().unwrap_or("default").to_string(),
            queue_wait_s: submitted.map_or(0.0, |at| seconds(created, at)),
            to_running_s: submitted.zip(running).map(|(from, to)| seconds(from, to)),
            run_s: started.map(|from| seconds(from, finished)),
            execution_timeout_s: request["execution_timeout_seconds"].as_u64().unwrap_or(0),
            report_latency_s: reported.map(|at| seconds(at, finished)),
            timed_out: state == "timed_out",
        });
    }
    Ok(found)
}

pub fn record_outage_on_start(db: &Connection, now_ms: u64) -> Result<Option<f64>, DepotError> {
    let last: Option<String> = db
        .query_row(
            "SELECT value FROM meta WHERE key = 'heartbeat_ms'",
            [],
            |r| r.get(0),
        )
        .ok();
    let Some(last) = last.and_then(|v| v.parse::<u64>().ok()) else {
        return Ok(None);
    };
    let gap = now_ms.saturating_sub(last);
    if gap <= OUTAGE_GAP_MS {
        return Ok(None);
    }
    db.execute(
        "INSERT OR REPLACE INTO meta (key, value) VALUES (?1, ?2)",
        [format!("{OUTAGE_PREFIX}{last:020}"), now_ms.to_string()],
    )
    .map_err(internal)?;
    Ok(Some(gap as f64 / 1000.0))
}

pub fn load_outages(db: &Connection, since_ms: u64) -> Result<Vec<f64>, DepotError> {
    let mut statement = db
        .prepare("SELECT key, value FROM meta WHERE key LIKE 'outage:%' ORDER BY key")
        .map_err(internal)?;
    let rows = statement
        .query_map([], |r| Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?)))
        .map_err(internal)?;
    let mut found = Vec::new();
    for row in rows {
        let (key, end) = row.map_err(internal)?;
        let start = key
            .trim_start_matches(OUTAGE_PREFIX)
            .parse::<u64>()
            .unwrap_or(0);
        let end = end.parse::<u64>().unwrap_or(0);
        if end >= since_ms {
            found.push(end.saturating_sub(start) as f64 / 1000.0);
        }
    }
    Ok(found)
}

pub fn knobs(config: &DepotConfig, trips: &[TripTimes]) -> Knobs {
    let mut timeouts: Vec<(String, u64)> = Vec::new();
    for trip in trips {
        match timeouts
            .iter_mut()
            .find(|(profile, _)| *profile == trip.profile)
        {
            Some(known) => known.1 = trip.execution_timeout_s,
            None => timeouts.push((trip.profile.clone(), trip.execution_timeout_s)),
        }
    }
    Knobs {
        report_wait_s: config.server.report_wait_seconds.unwrap_or(600),
        start_timeout_s: PROPOSED_START_TIMEOUT_S,
        queue_timeout_s: config.limits.queue_timeout_seconds,
        execution_timeouts_s: timeouts,
    }
}

pub fn warnings(
    db: &Connection,
    config: &DepotConfig,
    now_ms: u64,
) -> Result<Vec<String>, DepotError> {
    let since = now_ms.saturating_sub(7 * DAY_MS);
    let trips = load_trips(db, since)?;
    let outages = load_outages(db, since)?;
    Ok(tune(&trips, &outages, &knobs(config, &trips)).warnings)
}

fn spread_text(label: &str, spread: Option<Spread>) -> String {
    match spread {
        Some(s) => format!(
            "  {label}: p50 {:.0} s, p95 {:.0} s, max {:.0} s\n",
            s.p50, s.p95, s.max
        ),
        None => format!("  {label}: no data\n"),
    }
}

pub fn render(days: u64, tuning: &Tuning) -> String {
    let mut text = format!("last {days} days: {} trips\n", tuning.trips);
    text.push_str(&spread_text("time to placement", tuning.queue_wait));
    text.push_str(&spread_text("time to running", tuning.to_running));
    text.push_str(&spread_text("report latency", tuning.report_latency));
    for r in &tuning.recommendations {
        text.push_str(&format!(
            "  {}: now {} s, recommended {} s ({})\n",
            r.knob, r.current_s, r.recommended_s, r.reason
        ));
    }
    for line in &tuning.effects {
        text.push_str(&format!("  would have changed: {line}\n"));
    }
    for warning in &tuning.warnings {
        text.push_str(&format!("  warning: {warning}\n"));
    }
    text
}

pub fn profile_text(
    db: &Connection,
    config: &DepotConfig,
    now_ms: u64,
) -> Result<String, DepotError> {
    let mut by_profile: std::collections::BTreeMap<String, Vec<FinishedRun>> = Default::default();
    for run in finished_runs(db, now_ms.saturating_sub(7 * DAY_MS))? {
        let profile = run
            .request
            .profile
            .clone()
            .unwrap_or_else(|| "default".into());
        by_profile.entry(profile).or_default().push(run);
    }
    let sorted = |mut seconds: Vec<f64>| {
        seconds.sort_by(f64::total_cmp);
        seconds
    };
    let mut text = String::new();
    for (profile, runs) in &by_profile {
        let ran = sorted(runs.iter().map(|r| r.run_s).collect());
        let spread = RunSpread::of(&ran).filter(RunSpread::trusted);
        text.push_str(&match spread {
            Some(s) => format!(
                "  profile {profile}: {} runs, recommended estimate {:.0} s (p90)\n",
                ran.len(),
                s.p90
            ),
            None => format!(
                "  profile {profile}: {} runs, no estimate recommended yet (needs {MIN_SAMPLES})\n",
                ran.len()
            ),
        });
        let mut principals: Vec<&str> = runs.iter().map(|r| r.principal.as_str()).collect();
        principals.sort_unstable();
        principals.dedup();
        for principal in principals {
            for (source, noun) in [
                ("declared", "an estimate"),
                ("history", "a history estimate"),
            ] {
                let group: Vec<(&FinishedRun, u64)> = runs
                    .iter()
                    .filter(|r| {
                        r.principal == principal && r.estimate_source.as_deref() == Some(source)
                    })
                    .filter_map(|r| r.estimate_seconds.map(|e| (r, e)))
                    .collect();
                if group.is_empty() {
                    continue;
                }
                let estimates = sorted(group.iter().map(|(_, e)| *e as f64).collect());
                let actual = sorted(group.iter().map(|(r, _)| r.run_s).collect());
                let past = group.iter().filter(|(r, e)| r.run_s > *e as f64).count();
                text.push_str(&format!(
                    "  profile {profile}, {principal}: {} with {noun}, {source} p50 {:.0} s p90 {:.0} s, ran p50 {:.0} s p90 {:.0} s, {past} of {} ({}%) ran past the estimate\n",
                    group.len(),
                    percentile(&estimates, 50),
                    percentile(&estimates, 90),
                    percentile(&actual, 50),
                    percentile(&actual, 90),
                    group.len(),
                    past * 100 / group.len()
                ));
            }
        }
        let timeout = config.profile(profile).ok().map_or_else(
            || runs[runs.len() - 1].request.execution_timeout_seconds,
            |p| p.execution_timeout_seconds,
        );
        text.push_str(&format!(
            "  profile {profile}: execution timeout {timeout} s, p99 run time {:.0} s\n",
            percentile(&ran, 99)
        ));
    }
    Ok(text)
}

pub fn run(config: Option<&std::path::Path>, json: bool) -> u8 {
    let loaded = DepotConfig::load(discover(config).as_deref());
    let config = match loaded {
        Ok(config) => config,
        Err(e) => {
            eprintln!("depot: {} [{}]", e.message, e.code.as_str());
            return exit::VALIDATION;
        }
    };
    let journal = config.server.state_dir.join("journal.sqlite");
    let opened = Connection::open_with_flags(&journal, rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY)
        .map_err(|e| {
            DepotError::new(
                ErrorCode::InvalidConfig,
                format!("{}: {e}", journal.display()),
            )
        });
    let db = match opened {
        Ok(db) => db,
        Err(e) => {
            eprintln!(
                "depot: {} (run tune on the coordinator's host) [{}]",
                e.message,
                e.code.as_str()
            );
            return exit::VALIDATION;
        }
    };
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| d.as_millis() as u64);
    let mut windows = Vec::new();
    for days in [7u64, 30] {
        let since = now.saturating_sub(days * DAY_MS);
        let loaded = load_trips(&db, since).and_then(|trips| {
            let outages = load_outages(&db, since)?;
            let tuning = tune(&trips, &outages, &knobs(&config, &trips));
            Ok(tuning)
        });
        match loaded {
            Ok(tuning) => windows.push((days, tuning)),
            Err(e) => {
                eprintln!("depot: {} [{}]", e.message, e.code.as_str());
                return exit::INFRASTRUCTURE;
            }
        }
    }
    if json {
        let body: Vec<_> = windows
            .iter()
            .map(|(days, tuning)| serde_json::json!({"days": days, "tuning": tuning}))
            .collect();
        println!("{}", serde_json::Value::from(body));
    } else {
        for (days, tuning) in &windows {
            print!("{}", render(*days, tuning));
        }
        match profile_text(&db, &config, now) {
            Ok(text) if !text.is_empty() => print!("per profile, last 7 days\n{text}"),
            Ok(_) => {}
            Err(e) => {
                eprintln!("depot: {} [{}]", e.message, e.code.as_str());
                return exit::INFRASTRUCTURE;
            }
        }
    }
    0
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::store;
    use busfactory_depot_core::tuning::tune;
    use rusqlite::params;

    const DAY_MS: u64 = 86_400_000;

    fn journal() -> (tempfile::TempDir, Connection) {
        let dir = tempfile::tempdir().unwrap();
        let db = store::open(&dir.path().join("journal.sqlite"), "p").unwrap();
        (dir, db)
    }

    #[allow(clippy::too_many_arguments)]
    fn trip(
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
        let (passenger, att) = (format!("passenger-{n}"), format!("att-{n}"));
        let ms = |v: Option<u64>| v.map(|v| v as i64);
        let (created, submitted, running, finished) =
            (created as i64, ms(submitted), ms(running), ms(finished));
        let request = format!(r#"{{"execution_timeout_seconds":{timeout},"profile":"rust"}}"#);
        db.execute(
            "INSERT INTO passengers (id, principal, idempotency_key, request, trip_id, created_ms) VALUES (?1, 'ci', ?1, ?2, ?3, ?4)",
            params![passenger, request, att, created],
        )
        .unwrap();
        let report = report_finished.map(|ms| format!(r#"{{"finished_at_ms":{ms}}}"#));
        db.execute(
            "INSERT INTO trips (id, ticket_id, number, state, created_ms, updated_ms, started_ms, finished_ms, report) VALUES (?1, ?2, 1, ?3, ?4, ?4, ?5, ?6, ?7)",
            params![att, passenger, state, created, running, finished, report],
        )
        .unwrap();
        for (state, at) in [("submitted", submitted), ("running", running)] {
            if let Some(at) = at {
                db.execute(
                    "INSERT INTO events (id, trip_id, at_ms, state) VALUES (?1, ?2, ?3, ?4)",
                    params![format!("{att}-{state}"), att, at, state],
                )
                .unwrap();
            }
        }
    }

    #[test]
    fn tune_names_its_interval_time_to_placement_and_not_queue_wait_992() {
        let spread = busfactory_depot_core::tuning::Spread {
            p50: 10.0,
            p95: 20.0,
            max: 30.0,
        };
        let tuning = Tuning {
            trips: 1,
            queue_wait: Some(spread),
            to_running: None,
            report_latency: None,
            recommendations: Vec::new(),
            warnings: Vec::new(),
            effects: Vec::new(),
        };
        let text = render(7, &tuning);
        assert!(text.contains("time to placement: p50 10 s"), "{text}");
        assert!(!text.contains("queue wait"), "{text}");
    }

    #[test]
    fn durations_come_from_the_journal_for_trips_that_ended() {
        let (_dir, db) = journal();
        trip(
            &db,
            1,
            "succeeded",
            0,
            Some(10_000),
            Some(40_000),
            Some(140_000),
            Some(138_000),
            1800,
        );
        trip(
            &db,
            2,
            "timed_out",
            1_000,
            Some(11_000),
            Some(41_000),
            Some(1_841_000),
            None,
            1800,
        );
        trip(&db, 3, "queued", 2_000, None, None, None, None, 1800);
        let found = load_trips(&db, 0).unwrap();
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
    fn only_trips_that_ended_inside_the_window_count() {
        let (_dir, db) = journal();
        trip(
            &db,
            1,
            "succeeded",
            0,
            Some(1_000),
            Some(2_000),
            Some(3_000),
            None,
            60,
        );
        trip(
            &db,
            2,
            "succeeded",
            0,
            Some(1_000),
            Some(2_000),
            Some(9_000),
            None,
            60,
        );
        assert_eq!(load_trips(&db, 5_000).unwrap().len(), 1);
    }

    #[test]
    fn a_restart_after_a_silence_is_recorded_as_an_outage() {
        let (_dir, db) = journal();
        assert_eq!(record_outage_on_start(&db, 1_000_000).unwrap(), None);
        db.execute(
            "INSERT INTO meta (key, value) VALUES ('heartbeat_ms', '1000000')",
            [],
        )
        .unwrap();
        assert_eq!(record_outage_on_start(&db, 1_005_000).unwrap(), None);
        assert_eq!(record_outage_on_start(&db, 1_120_000).unwrap(), Some(120.0));
        assert_eq!(load_outages(&db, 0).unwrap(), [120.0]);
        assert!(load_outages(&db, 2_000_000).unwrap().is_empty());
    }

    #[test]
    fn a_minute_between_heartbeats_is_not_an_outage() {
        let (_dir, db) = journal();
        db.execute(
            "INSERT INTO meta (key, value) VALUES ('heartbeat_ms', '1000000')",
            [],
        )
        .unwrap();
        assert_eq!(record_outage_on_start(&db, 1_060_000).unwrap(), None);
        assert_eq!(record_outage_on_start(&db, 1_089_000).unwrap(), None);
        assert!(load_outages(&db, 0).unwrap().is_empty());
    }

    #[test]
    fn knobs_read_the_config_and_the_profiles_seen() {
        let mut config = DepotConfig::default();
        config.server.report_wait_seconds = Some(21_600);
        let trips = [TripTimes {
            profile: "rust".into(),
            queue_wait_s: 1.0,
            to_running_s: Some(1.0),
            run_s: Some(1.0),
            execution_timeout_s: 777,
            report_latency_s: None,
            timed_out: false,
        }];
        let k = knobs(&config, &trips);
        assert_eq!(k.report_wait_s, 21_600);
        assert_eq!(k.start_timeout_s, PROPOSED_START_TIMEOUT_S);
        assert_eq!(k.queue_timeout_s, config.limits.queue_timeout_seconds);
        assert_eq!(k.execution_timeouts_s.len(), 1);
        assert_eq!(k.execution_timeouts_s[0].0, "rust");
        assert_eq!(knobs(&DepotConfig::default(), &[]).report_wait_s, 600);
    }

    #[test]
    fn doctor_warns_when_the_data_says_a_value_is_too_low() {
        let (_dir, db) = journal();
        for n in 1..=5 {
            let base = u64::from(n) * 1_000;
            trip(
                &db,
                n,
                "succeeded",
                base,
                Some(base + 1_000),
                Some(base + 2_000),
                Some(base + 2_000 + 1_500_000),
                None,
                600,
            );
        }
        let found = warnings(&db, &DepotConfig::default(), 10 * DAY_MS).unwrap();
        assert!(
            found.is_empty(),
            "trips older than the window do not count: {found:?}"
        );
        let found = warnings(&db, &DepotConfig::default(), 1_600_000 + 3_000).unwrap();
        assert!(
            found
                .iter()
                .any(|w| w.contains("execution_timeout rust") && w.contains("below")),
            "{found:?}"
        );
        let _ = tune(&[], &[], &knobs(&DepotConfig::default(), &[]));
    }

    #[test]
    fn the_tune_text_names_every_knob_and_its_reason() {
        let (_dir, db) = journal();
        trip(
            &db,
            1,
            "succeeded",
            0,
            Some(1_000),
            Some(2_000),
            Some(102_000),
            Some(101_000),
            1800,
        );
        let found = load_trips(&db, 0).unwrap();
        let t = tune(&found, &[], &knobs(&DepotConfig::default(), &found));
        let text = render(7, &t);
        assert!(text.starts_with("last 7 days: 1 trips"), "{text}");
        assert!(text.contains("report_wait"));
        assert!(text.contains("execution_timeout rust"));
        assert!(text.contains("p50"));
    }
}
