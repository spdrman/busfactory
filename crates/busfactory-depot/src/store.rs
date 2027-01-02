//! The coordinator's journal: passengers, trips, events, retained output and staged luggage, in one
//! SQLite file (WAL, full sync, so an id that was returned survives a kill).

use std::path::{Path, PathBuf};

use busfactory_depot_core::api::{CacheCopy, CacheKeyInfo, ParcelInfo};
use busfactory_depot_core::report::{FinalReport, LogChunk, LogStream, Termination};
use busfactory_depot_core::{
    DepotError, ErrorCode, PassengerRequest, PassengerState, PassengerStatus, TicketId, TripStatus,
};
use rusqlite::{params, Connection, OptionalExtension, Row};

const BASELINE_VERSION: u32 = 100;

const BASELINE: &str = "
    CREATE TABLE meta (key TEXT PRIMARY KEY, value TEXT NOT NULL);
    CREATE TABLE passengers (
        id TEXT PRIMARY KEY,
        principal TEXT NOT NULL,
        idempotency_key TEXT NOT NULL,
        request TEXT NOT NULL,
        trip_id TEXT NOT NULL,
        created_ms INTEGER NOT NULL,
        cache_key TEXT,
        UNIQUE (principal, idempotency_key)
    );
    CREATE TABLE trips (
        id TEXT PRIMARY KEY,
        ticket_id TEXT NOT NULL REFERENCES passengers (id),
        number INTEGER NOT NULL,
        state TEXT NOT NULL,
        reason TEXT,
        bus_id TEXT,
        created_ms INTEGER NOT NULL,
        updated_ms INTEGER NOT NULL,
        started_ms INTEGER,
        finished_ms INTEGER,
        outcome TEXT,
        confirmed INTEGER NOT NULL DEFAULT 0,
        logs_truncated INTEGER NOT NULL DEFAULT 0,
        report TEXT,
        log_bytes INTEGER NOT NULL DEFAULT 0,
        purged INTEGER NOT NULL DEFAULT 0,
        gone INTEGER NOT NULL DEFAULT 0,
        freed_bytes INTEGER,
        leftover_note TEXT,
        log_seq INTEGER NOT NULL DEFAULT 0,
        intent TEXT,
        auto INTEGER NOT NULL DEFAULT 0,
        not_before_ms INTEGER,
        avoid_bus TEXT,
        UNIQUE (ticket_id, number)
    );
    CREATE TABLE events (
        id TEXT PRIMARY KEY,
        trip_id TEXT NOT NULL,
        at_ms INTEGER NOT NULL,
        state TEXT NOT NULL,
        reason TEXT
    );
    CREATE TABLE logs (
        trip_id TEXT NOT NULL,
        seq INTEGER NOT NULL,
        stream TEXT NOT NULL,
        data TEXT NOT NULL,
        at_ms INTEGER NOT NULL,
        PRIMARY KEY (trip_id, seq)
    );
    CREATE TABLE luggage (digest TEXT PRIMARY KEY, bytes INTEGER NOT NULL, created_ms INTEGER NOT NULL);
    CREATE TABLE parcels (
        trip_id TEXT NOT NULL,
        id TEXT NOT NULL,
        name TEXT NOT NULL,
        size INTEGER NOT NULL,
        sha256 TEXT NOT NULL,
        PRIMARY KEY (trip_id, id)
    );
    CREATE TABLE buses (
        id TEXT PRIMARY KEY,
        hostname TEXT NOT NULL,
        arch TEXT NOT NULL,
        first_seen_ms INTEGER NOT NULL,
        last_seen_ms INTEGER NOT NULL,
        last_state TEXT NOT NULL,
        eligible INTEGER NOT NULL,
        nano_cpus INTEGER NOT NULL,
        memory_bytes INTEGER NOT NULL,
        gone INTEGER NOT NULL DEFAULT 0
    );
    CREATE TABLE audit (
        id INTEGER PRIMARY KEY AUTOINCREMENT,
        at_ms INTEGER NOT NULL,
        actor TEXT NOT NULL,
        kind TEXT NOT NULL,
        subject TEXT NOT NULL,
        detail TEXT NOT NULL
    );
    CREATE INDEX audit_at ON audit (at_ms);
    CREATE TABLE roster (
        hostname TEXT PRIMARY KEY COLLATE NOCASE,
        standing TEXT NOT NULL,
        why TEXT NOT NULL,
        actor TEXT NOT NULL,
        at_ms INTEGER NOT NULL,
        role TEXT
    );
    CREATE TABLE cooling (bus TEXT PRIMARY KEY, until_ms INTEGER NOT NULL);
    CREATE TABLE cache_keys (
        principal TEXT NOT NULL,
        platform TEXT NOT NULL,
        key TEXT NOT NULL,
        pr INTEGER,
        repo TEXT,
        state TEXT NOT NULL DEFAULT 'clean',
        generation INTEGER NOT NULL DEFAULT 1,
        created_ms INTEGER NOT NULL,
        last_used_ms INTEGER NOT NULL,
        strikes INTEGER NOT NULL DEFAULT 0,
        destroy_reason TEXT,
        destroy_started_ms INTEGER,
        PRIMARY KEY (principal, platform, key)
    );
    CREATE TABLE cache_key_buses (
        principal TEXT NOT NULL,
        platform TEXT NOT NULL,
        key TEXT NOT NULL,
        bus TEXT NOT NULL,
        volume TEXT NOT NULL,
        bytes INTEGER,
        updated_ms INTEGER NOT NULL,
        doomed INTEGER NOT NULL DEFAULT 0,
        PRIMARY KEY (principal, platform, key, bus),
        FOREIGN KEY (principal, platform, key) REFERENCES cache_keys (principal, platform, key) ON DELETE CASCADE
    );
    CREATE TABLE cache_destroyed (
        principal TEXT NOT NULL,
        platform TEXT NOT NULL,
        key TEXT NOT NULL,
        reason TEXT NOT NULL,
        destroyed_ms INTEGER NOT NULL,
        PRIMARY KEY (principal, platform, key)
    );
    CREATE TABLE cache_forgotten_buses (
        bus TEXT PRIMARY KEY,
        forgotten_ms INTEGER NOT NULL
    );
";

const MIGRATIONS: &[&str] = &[
    "
    ALTER TABLE passengers ADD COLUMN queue TEXT NOT NULL DEFAULT 'default';
    CREATE INDEX passengers_queue ON passengers (queue);
",
    "
    CREATE INDEX trips_finished ON trips (finished_ms) WHERE finished_ms IS NOT NULL;
    CREATE INDEX trips_started ON trips (started_ms) WHERE started_ms IS NOT NULL;
    CREATE INDEX passengers_created ON passengers (created_ms);
    ALTER TABLE passengers ADD COLUMN expected_run_ms INTEGER;
    ALTER TABLE passengers ADD COLUMN submit_group TEXT;
",
];

/// A passenger's current trip joined to the passenger, in the order [`passenger_row`] reads.
const SELECT_PASSENGER: &str = "SELECT j.id, j.principal, j.request, j.created_ms,
    a.id, a.number, a.state, a.reason, a.bus_id, a.created_ms, a.updated_ms,
    a.started_ms, a.finished_ms, a.outcome, a.confirmed, a.report, a.freed_bytes, a.leftover_note,
    j.queue, j.git_repo, (SELECT submitter FROM passenger_submitters WHERE passenger_id = j.id),
    j.submit_group, j.estimate_seconds, j.estimate_source
    FROM passengers j JOIN trips a ON a.id = j.trip_id";

/// A passenger and whether the backend has been seen to hold its current trip.
pub struct Record {
    pub passenger: PassengerStatus,
    pub confirmed: bool,
}

pub fn internal(e: impl std::fmt::Display) -> DepotError {
    DepotError::new(ErrorCode::Internal, format!("journal: {e}"))
}

fn open_reader(path: &Path) -> Result<Connection, DepotError> {
    let db = Connection::open_with_flags(
        path,
        rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY | rusqlite::OpenFlags::SQLITE_OPEN_NO_MUTEX,
    )
    .map_err(internal)?;
    db.busy_timeout(std::time::Duration::from_secs(5))
        .map_err(internal)?;
    Ok(db)
}

const IDLE_READERS: usize = 4;

pub struct Readers {
    path: PathBuf,
    idle: std::sync::Mutex<Vec<Connection>>,
}

pub struct Reader<'a> {
    pool: &'a Readers,
    db: Option<Connection>,
}

impl Readers {
    pub fn new(path: &Path) -> Result<Self, DepotError> {
        let first = open_reader(path)?;
        Ok(Self {
            path: path.to_path_buf(),
            idle: std::sync::Mutex::new(vec![first]),
        })
    }

    pub fn get(&self) -> Result<Reader<'_>, DepotError> {
        let idle = self
            .idle
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .pop();
        let db = match idle {
            Some(db) => db,
            None => open_reader(&self.path)?,
        };
        Ok(Reader {
            pool: self,
            db: Some(db),
        })
    }
}

impl std::ops::Deref for Reader<'_> {
    type Target = Connection;

    fn deref(&self) -> &Connection {
        self.db
            .as_ref()
            .expect("a reader holds its connection until it is dropped")
    }
}

impl Drop for Reader<'_> {
    fn drop(&mut self) {
        let Some(db) = self.db.take() else { return };
        let mut idle = self
            .pool
            .idle
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if idle.len() < IDLE_READERS {
            idle.push(db);
        }
    }
}

pub fn bump_generation(db: &Connection) -> Result<u64, DepotError> {
    db.execute(
        "INSERT INTO meta (key, value) VALUES ('driver_generation', '1')
         ON CONFLICT (key) DO UPDATE SET value = CAST(value AS INTEGER) + 1",
        [],
    )
    .map_err(internal)?;
    db.query_row(
        "SELECT CAST(value AS INTEGER) FROM meta WHERE key = 'driver_generation'",
        [],
        |r| r.get::<_, i64>(0),
    )
    .map(|generation| generation as u64)
    .map_err(internal)
}

pub fn open(path: &Path, fleet: &str) -> Result<Connection, DepotError> {
    let mut db = Connection::open(path).map_err(internal)?;
    db.busy_timeout(std::time::Duration::from_secs(5))
        .map_err(internal)?;
    let mut done: u32 = db
        .pragma_query_value(None, "user_version", |r| r.get(0))
        .map_err(internal)?;
    if (1..BASELINE_VERSION).contains(&done) {
        return Err(DepotError::new(
            ErrorCode::InvalidConfig,
            format!(
                "{} was written by an older release and has to be converted first",
                path.display()
            ),
        ));
    }
    db.pragma_update(None, "journal_mode", "WAL")
        .map_err(internal)?;
    db.pragma_update(None, "synchronous", "FULL")
        .map_err(internal)?;
    db.pragma_update(None, "foreign_keys", true)
        .map_err(internal)?;
    if done == 0 {
        let tx = db.transaction().map_err(internal)?;
        tx.execute_batch(BASELINE).map_err(internal)?;
        tx.pragma_update(None, "user_version", BASELINE_VERSION)
            .map_err(internal)?;
        tx.commit().map_err(internal)?;
        done = BASELINE_VERSION;
    }
    let applied = (done - BASELINE_VERSION) as usize;
    if applied > MIGRATIONS.len() {
        return Err(DepotError::new(
            ErrorCode::InvalidConfig,
            format!("{} was written by a newer depot", path.display()),
        ));
    }
    for (run, sql) in (BASELINE_VERSION + 1..).zip(MIGRATIONS).skip(applied) {
        let tx = db.transaction().map_err(internal)?;
        tx.execute_batch(sql).map_err(internal)?;
        tx.pragma_update(None, "user_version", run)
            .map_err(internal)?;
        tx.commit().map_err(internal)?;
    }
    db.execute_batch(
        "CREATE TABLE IF NOT EXISTS luggage_objects (
            sha256 TEXT PRIMARY KEY,
            size INTEGER NOT NULL,
            bytes INTEGER NOT NULL,
            refs INTEGER NOT NULL DEFAULT 0,
            touched_ms INTEGER NOT NULL
        );
        CREATE INDEX IF NOT EXISTS luggage_objects_unnamed ON luggage_objects (touched_ms) WHERE refs = 0;
        CREATE TABLE IF NOT EXISTS luggage_object_refs (
            digest TEXT PRIMARY KEY,
            shas BLOB NOT NULL
        );
        CREATE TABLE IF NOT EXISTS passenger_submitters (
            passenger_id TEXT PRIMARY KEY REFERENCES passengers (id) ON DELETE CASCADE,
            submitter TEXT NOT NULL
        );",
    )
    .map_err(internal)?;
    let has_repo_column: i64 = db
        .query_row(
            "SELECT COUNT(*) FROM pragma_table_info('passengers') WHERE name = 'git_repo'",
            [],
            |r| r.get(0),
        )
        .map_err(internal)?;
    if has_repo_column == 0 {
        db.execute("ALTER TABLE passengers ADD COLUMN git_repo TEXT", [])
            .map_err(internal)?;
    }
    for (column, kind) in [("estimate_seconds", "INTEGER"), ("estimate_source", "TEXT")] {
        let present: i64 = db
            .query_row(
                "SELECT COUNT(*) FROM pragma_table_info('passengers') WHERE name = ?1",
                [column],
                |r| r.get(0),
            )
            .map_err(internal)?;
        if present == 0 {
            db.execute(
                &format!("ALTER TABLE passengers ADD COLUMN {column} {kind}"),
                [],
            )
            .map_err(internal)?;
        }
    }
    db.execute(
        "INSERT OR IGNORE INTO meta (key, value) VALUES ('fleet', ?1)",
        [fleet],
    )
    .map_err(internal)?;
    let owner: String = db
        .query_row("SELECT value FROM meta WHERE key = 'fleet'", [], |r| {
            r.get(0)
        })
        .map_err(internal)?;
    if owner != fleet {
        return Err(DepotError::new(
            ErrorCode::InvalidConfig,
            format!("this state directory belongs to fleet {owner:?}, not {fleet:?}"),
        ));
    }
    Ok(db)
}

/// Milliseconds and counters are far below `i64::MAX`; SQLite has no unsigned integers.
pub fn int(v: u64) -> i64 {
    i64::try_from(v).unwrap_or(i64::MAX)
}

fn passenger_row(r: &Row<'_>) -> rusqlite::Result<Record> {
    fn bad(e: impl std::error::Error + Send + Sync + 'static) -> rusqlite::Error {
        rusqlite::Error::FromSqlConversionFailure(0, rusqlite::types::Type::Text, Box::new(e))
    }
    let ms = |i: usize| r.get::<_, i64>(i).map(|v| u64::try_from(v).unwrap_or(0));
    let maybe_ms = |i: usize| {
        r.get::<_, Option<i64>>(i)
            .map(|v| v.map(|v| u64::try_from(v).unwrap_or(0)))
    };
    let state: PassengerState = r.get::<_, String>(6)?.parse().map_err(bad)?;
    let request: PassengerRequest = serde_json::from_str(&r.get::<_, String>(2)?).map_err(bad)?;
    let outcome = r
        .get::<_, Option<String>>(13)?
        .map(|o| serde_json::from_str(&o))
        .transpose()
        .map_err(bad)?;
    let report: Option<FinalReport> = r
        .get::<_, Option<String>>(15)?
        .and_then(|text| serde_json::from_str(&text).ok());
    Ok(Record {
        passenger: PassengerStatus {
            git_repo: r.get(19)?,
            id: r.get::<_, String>(0)?.parse().map_err(bad)?,
            state,
            reason: r.get(7)?,
            trip: TripStatus {
                id: r.get::<_, String>(4)?.parse().map_err(bad)?,
                number: r.get(5)?,
                state,
                bus_id: r.get(8)?,
                created_at_ms: ms(9)?,
                started_at_ms: maybe_ms(11)?,
                finished_at_ms: maybe_ms(12)?,
                outcome,
                peak_memory_bytes: report.as_ref().and_then(|r| r.peak_memory_bytes),
                peak_anon_bytes: report.as_ref().and_then(|r| r.peak_anon_bytes),
                cpu_usec: report.as_ref().and_then(|r| r.cpu_usec),
                freed_bytes: r
                    .get::<_, Option<i64>>(16)?
                    .map(|b| u64::try_from(b).unwrap_or(0)),
                leftover_note: r.get(17)?,
                cache_start: report.as_ref().and_then(|r| r.keep).map(|k| k.start),
                reserved_memory_bytes: Some(request.seat_reservation().memory_bytes),
                last_borrower_at_ms: None,
            },
            request,
            principal: r.get(1)?,
            created_at_ms: ms(3)?,
            updated_at_ms: ms(10)?,
            hint: None,
            placement: None,
            estimate: None,
            estimate_seconds: r
                .get::<_, Option<i64>>(22)?
                .map(|s| u64::try_from(s).unwrap_or(0)),
            estimate_source: r.get(23)?,
            submitter: r.get(20)?,
            group: r.get(21)?,
            queue: Some(r.get(18)?),
            target: None,
        },
        confirmed: r.get(14)?,
    })
}

pub fn backfill_queues(
    db: &mut Connection,
    resolve: impl Fn(&PassengerRequest) -> Result<String, DepotError>,
) -> Result<usize, DepotError> {
    let tx = db.transaction().map_err(internal)?;
    let done: bool = tx
        .query_row(
            "SELECT EXISTS (SELECT 1 FROM meta WHERE key = 'queue_backfill')",
            [],
            |r| r.get(0),
        )
        .map_err(internal)?;
    if done {
        return Ok(0);
    }
    let unfinished: Vec<(String, String)> = {
        let mut stmt = tx
            .prepare(
                "SELECT j.id, j.request FROM passengers j JOIN trips a ON a.id = j.trip_id
                 WHERE a.finished_ms IS NULL AND a.gone = 0",
            )
            .map_err(internal)?;
        let rows = stmt
            .query_map([], |r| Ok((r.get(0)?, r.get(1)?)))
            .map_err(internal)?
            .collect::<rusqlite::Result<_>>()
            .map_err(internal)?;
        rows
    };
    for (id, request) in &unfinished {
        let request: PassengerRequest = serde_json::from_str(request).map_err(internal)?;
        tx.execute(
            "UPDATE passengers SET queue = ?2 WHERE id = ?1",
            params![id, resolve(&request)?],
        )
        .map_err(internal)?;
    }
    tx.execute(
        "INSERT INTO meta (key, value) VALUES ('queue_backfill', 'done')",
        [],
    )
    .map_err(internal)?;
    tx.commit().map_err(internal)?;
    Ok(unfinished.len())
}

pub fn passenger(db: &Connection, id: TicketId) -> Result<Option<Record>, DepotError> {
    db.query_row(
        &format!("{SELECT_PASSENGER} WHERE j.id = ?1"),
        [id.to_string()],
        passenger_row,
    )
    .optional()
    .map_err(internal)
}

pub fn passenger_by_key(
    db: &Connection,
    principal: &str,
    key: &str,
) -> Result<Option<Record>, DepotError> {
    db.query_row(
        &format!("{SELECT_PASSENGER} WHERE j.principal = ?1 AND j.idempotency_key = ?2"),
        [principal, key],
        passenger_row,
    )
    .optional()
    .map_err(internal)
}

/// Newest first. `principal` limits the answer to one owner.
pub fn list(
    db: &Connection,
    principal: Option<&str>,
    query: &busfactory_depot_core::api::ListQuery,
    limit: u32,
) -> Result<Vec<PassengerStatus>, DepotError> {
    let sql = format!(
        "{SELECT_PASSENGER}
         WHERE (?1 IS NULL OR j.principal = ?1)
           AND (?2 IS NULL OR a.state = ?2)
           AND (?3 IS NULL OR json_extract(j.request, '$.project') = ?3)
           AND (?4 IS NULL OR json_extract(j.request, '$.driver') = ?4)
           AND (?5 IS NULL OR j.id < ?5)
         ORDER BY j.id DESC LIMIT ?6"
    );
    let mut statement = db.prepare(&sql).map_err(internal)?;
    let rows = statement
        .query_map(
            params![
                principal,
                query.state.map(PassengerState::as_str),
                query.project,
                query.driver,
                query.cursor.map(|c| c.to_string()),
                limit,
            ],
            passenger_row,
        )
        .map_err(internal)?;
    rows.map(|r| r.map(|r| r.passenger))
        .collect::<Result<_, _>>()
        .map_err(internal)
}

/// Current trips in any of `states`, oldest trip first: the dispatch order. One marked `gone`
/// (unknown, and the fleet holds nothing of it any more) is left out: there is nothing to follow and
/// it takes no slot.
pub fn in_states(db: &Connection, states: &[PassengerState]) -> Result<Vec<Record>, DepotError> {
    let marks = vec!["?"; states.len()].join(",");
    let mut statement = db
        .prepare(&format!(
            "{SELECT_PASSENGER} WHERE a.state IN ({marks}) AND a.gone = 0 ORDER BY a.id"
        ))
        .map_err(internal)?;
    let rows = statement
        .query_map(
            rusqlite::params_from_iter(states.iter().map(|s| s.as_str())),
            passenger_row,
        )
        .map_err(internal)?;
    rows.collect::<Result<_, _>>().map_err(internal)
}

pub fn logs(
    db: &Connection,
    dir: &Path,
    trip: &str,
    cursor: u64,
    max_bytes: usize,
) -> Result<(Vec<LogChunk>, u64, bool), DepotError> {
    let mut statement = db
        .prepare(
            "SELECT seq, stream, data, at_ms FROM logs WHERE trip_id = ?1 AND seq > ?2 ORDER BY seq",
        )
        .map_err(internal)?;
    let rows = statement
        .query_map(params![trip, int(cursor)], |r| {
            Ok(LogChunk {
                seq: u64::try_from(r.get::<_, i64>(0)?).unwrap_or(0),
                stream: if r.get::<_, String>(1)? == "stderr" {
                    LogStream::Stderr
                } else {
                    LogStream::Stdout
                },
                data: r.get(2)?,
                at_ms: u64::try_from(r.get::<_, i64>(3)?).unwrap_or(0),
            })
        })
        .map_err(internal)?;
    let mut all = rows.collect::<Result<Vec<_>, _>>().map_err(internal)?;
    let from = all.last().map_or(cursor, |c| c.seq);
    let acknowledged = acknowledged_log(db, trip)?;
    all.extend(
        read_log_file(dir, trip)
            .into_iter()
            .filter(|c| c.seq > from && c.seq <= acknowledged),
    );
    let mut page: Vec<LogChunk> = Vec::new();
    let mut left = max_bytes;
    for chunk in all {
        if chunk.data.len() > left && !page.is_empty() {
            break;
        }
        left = left.saturating_sub(chunk.data.len());
        page.push(chunk);
    }
    let truncated = db
        .query_row(
            "SELECT logs_truncated FROM trips WHERE id = ?1",
            [trip],
            |r| r.get(0),
        )
        .map_err(internal)?;
    Ok((page, last_log(db, trip)?, truncated))
}

fn log_file(dir: &Path, trip: &str) -> PathBuf {
    dir.join("logs").join(format!("{trip}.jsonl"))
}

fn read_log_file(dir: &Path, trip: &str) -> Vec<LogChunk> {
    let Ok(text) = std::fs::read_to_string(log_file(dir, trip)) else {
        return Vec::new();
    };
    let mut last = 0;
    let mut kept = Vec::new();
    for chunk in text
        .lines()
        .filter_map(|l| serde_json::from_str::<LogChunk>(l).ok())
    {
        if chunk.seq > last {
            last = chunk.seq;
            kept.push(chunk);
        }
    }
    kept
}

pub fn clamp_logs(db: &Connection, dir: &Path) -> Result<(), DepotError> {
    let rows: Vec<(String, i64)> = db
        .prepare("SELECT id, log_seq FROM trips WHERE purged = 0 AND log_seq > 0")
        .map_err(internal)?
        .query_map([], |r| Ok((r.get(0)?, r.get(1)?)))
        .map_err(internal)?
        .collect::<Result<_, _>>()
        .map_err(internal)?;
    for (trip, seq) in rows {
        let intact = repair_log_file(dir, &trip);
        if intact < u64::try_from(seq).unwrap_or(0) {
            db.execute(
                "UPDATE trips SET log_seq = ?2 WHERE id = ?1",
                params![trip, int(intact)],
            )
            .map_err(internal)?;
        }
    }
    Ok(())
}

fn repair_log_file(dir: &Path, trip: &str) -> u64 {
    let file = log_file(dir, trip);
    let Ok(bytes) = std::fs::read(&file) else {
        return 0;
    };
    let (mut end, mut last) = (0, 0);
    for line in bytes.split_inclusive(|b| *b == b'\n') {
        let chunk = line
            .strip_suffix(b"\n")
            .and_then(|l| serde_json::from_slice::<LogChunk>(l).ok());
        match chunk {
            Some(c) => {
                last = last.max(c.seq);
                end += line.len();
            }
            None => break,
        }
    }
    if end < bytes.len() {
        let _ = std::fs::OpenOptions::new()
            .write(true)
            .open(&file)
            .and_then(|f| f.set_len(end as u64));
    }
    last
}

pub fn remove_log_file(dir: &Path, trip: &str) -> std::io::Result<bool> {
    match std::fs::remove_file(log_file(dir, trip)) {
        Ok(()) => Ok(true),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(false),
        Err(e) => Err(e),
    }
}

fn acknowledged_log(db: &Connection, trip: &str) -> Result<u64, DepotError> {
    db.query_row("SELECT log_seq FROM trips WHERE id = ?1", [trip], |r| {
        r.get::<_, i64>(0)
    })
    .map(|v| u64::try_from(v).unwrap_or(0))
    .or_else(|e| match e {
        rusqlite::Error::QueryReturnedNoRows => Ok(0),
        e => Err(internal(e)),
    })
}

pub fn entered_ms(
    db: &Connection,
    trip: &str,
    state: PassengerState,
) -> Result<Option<u64>, DepotError> {
    db.query_row(
        "SELECT MAX(at_ms) FROM events WHERE trip_id = ?1 AND state = ?2",
        params![trip, state.as_str()],
        |r| r.get::<_, Option<i64>>(0),
    )
    .map(|v| v.map(|v| u64::try_from(v).unwrap_or(0)))
    .map_err(internal)
}

pub fn last_log(db: &Connection, trip: &str) -> Result<u64, DepotError> {
    let kept = acknowledged_log(db, trip)?;
    let legacy = db
        .query_row(
            "SELECT COALESCE(MAX(seq), 0) FROM logs WHERE trip_id = ?1",
            [trip],
            |r| r.get::<_, i64>(0),
        )
        .map(|v| u64::try_from(v).unwrap_or(0))
        .map_err(internal)?;
    Ok(kept.max(legacy))
}

pub fn add_log(
    db: &Connection,
    dir: &Path,
    trip: &str,
    chunk: &LogChunk,
) -> Result<(), DepotError> {
    let file = log_file(dir, trip);
    let io =
        |e: std::io::Error| DepotError::new(ErrorCode::Internal, format!("passenger output: {e}"));
    if let Some(parent) = file.parent() {
        std::fs::create_dir_all(parent).map_err(io)?;
    }
    let mut line = serde_json::to_string(chunk).map_err(internal)?;
    line.push('\n');
    std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(&file)
        .and_then(|mut f| std::io::Write::write_all(&mut f, line.as_bytes()))
        .map_err(io)?;
    db.execute(
        "UPDATE trips SET log_seq = MAX(log_seq, ?2) WHERE id = ?1",
        params![trip, int(chunk.seq)],
    )
    .map_err(internal)?;
    Ok(())
}

pub fn note_reason(db: &Connection, trip: &str, reason: &str) -> Result<(), DepotError> {
    db.execute(
        "UPDATE trips SET reason = ?2 WHERE id = ?1 AND state = 'cancel_requested' AND reason IS NOT ?2",
        params![trip, reason],
    )
    .map(drop)
    .map_err(internal)
}

pub fn note_leftover(db: &Connection, trip: &str, reason: &str) -> Result<bool, DepotError> {
    db.execute(
        "UPDATE trips SET reason = CASE WHEN reason IS NULL THEN ?2 ELSE reason || '; ' || ?2 END
         WHERE id = ?1 AND finished_ms IS NOT NULL AND instr(COALESCE(reason, ''), ?3) = 0",
        params![trip, reason, crate::removal::STAMP],
    )
    .map(|rows| rows > 0)
    .map_err(internal)
}

pub fn clear_leftover(db: &Connection, trip: &str) -> Result<bool, DepotError> {
    db.execute(
        "UPDATE trips SET reason = CASE
             WHEN instr(reason, '; ' || ?2) > 0 THEN substr(reason, 1, instr(reason, '; ' || ?2) - 1)
             ELSE NULL END
         WHERE id = ?1 AND instr(COALESCE(reason, ''), ?2) > 0",
        params![trip, crate::removal::STAMP],
    )
    .map(|rows| rows > 0)
    .map_err(internal)
}

pub fn set_freed(db: &Connection, trip: &str, bytes: u64) -> Result<(), DepotError> {
    db.execute(
        "UPDATE trips SET freed_bytes = ?2 WHERE id = ?1",
        params![trip, int(bytes)],
    )
    .map(drop)
    .map_err(internal)
}

pub fn intent(db: &Connection, trip: &str) -> Result<Option<String>, DepotError> {
    db.query_row("SELECT intent FROM trips WHERE id = ?1", [trip], |r| {
        r.get(0)
    })
    .map_err(internal)
}

pub fn keep_intent(db: &Connection, trip: &str, intent: &str) -> Result<(), DepotError> {
    db.execute(
        "UPDATE trips SET intent = COALESCE(intent, ?2) WHERE id = ?1",
        params![trip, intent],
    )
    .map(drop)
    .map_err(internal)
}

pub fn note_doubtful(db: &Connection, trip: &str, buses: &[String]) -> Result<(), DepotError> {
    db.execute(
        "UPDATE trips SET intent = intent || '|doubtful:' || ?2
         WHERE id = ?1 AND intent IS NOT NULL AND instr(intent, '|') = 0",
        params![trip, buses.join(",")],
    )
    .map(drop)
    .map_err(internal)
}

pub fn doubtful_removals(db: &Connection) -> Result<Vec<(TicketId, u32, Vec<String>)>, DepotError> {
    let mut statement = db
        .prepare(
            "SELECT ticket_id, number, substr(intent, instr(intent, '|doubtful:') + 10) FROM trips
             WHERE finished_ms IS NULL AND instr(intent, '|doubtful:') > 0",
        )
        .map_err(internal)?;
    let rows = statement
        .query_map([], |r| {
            Ok((
                r.get::<_, String>(0)?,
                r.get::<_, u32>(1)?,
                r.get::<_, String>(2)?,
            ))
        })
        .map_err(internal)?;
    rows.map(|row| {
        let (passenger, number, buses) = row.map_err(internal)?;
        Ok((
            passenger.parse()?,
            number,
            buses.split(',').map(str::to_string).collect(),
        ))
    })
    .collect()
}

pub fn note_cache_bus(
    db: &Connection,
    principal: &str,
    platform: &str,
    key: &str,
    bus: &str,
    volume: &str,
    now_ms: u64,
) -> Result<(), DepotError> {
    db.execute(
        "INSERT OR IGNORE INTO cache_keys (principal, platform, key, created_ms, last_used_ms)
         VALUES (?1, ?2, ?3, ?4, ?4)",
        params![principal, platform, key, int(now_ms)],
    )
    .map_err(internal)?;
    db.execute(
        "INSERT INTO cache_key_buses (principal, platform, key, bus, volume, updated_ms)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6)
         ON CONFLICT (principal, platform, key, bus) DO UPDATE SET
            volume = excluded.volume, updated_ms = excluded.updated_ms, doomed = 0",
        params![principal, platform, key, bus, volume, int(now_ms)],
    )
    .map_err(internal)?;
    db.execute("DELETE FROM cache_forgotten_buses WHERE bus = ?1", [bus])
        .map_err(internal)?;
    db.execute(
        "UPDATE cache_keys SET last_used_ms = ?4 WHERE principal = ?1 AND platform = ?2 AND key = ?3",
        params![principal, platform, key, int(now_ms)],
    )
    .map_err(internal)?;
    db.execute(
        "UPDATE cache_key_buses SET doomed = 1
         WHERE principal = ?1 AND platform = ?2 AND key = ?3 AND bus != ?4",
        params![principal, platform, key, bus],
    )
    .map(drop)
    .map_err(internal)
}

pub fn note_cache_bytes(
    db: &Connection,
    principal: &str,
    platform: &str,
    key: &str,
    bus: &str,
    bytes: u64,
) -> Result<(), DepotError> {
    db.execute(
        "UPDATE cache_key_buses SET bytes = ?5
         WHERE principal = ?1 AND platform = ?2 AND key = ?3 AND bus = ?4",
        params![principal, platform, key, bus, int(bytes)],
    )
    .map(drop)
    .map_err(internal)
}

pub fn cache_bytes_by_bus(
    db: &Connection,
) -> Result<std::collections::HashMap<String, u64>, DepotError> {
    db.prepare("SELECT bus, SUM(COALESCE(bytes, 0)) FROM cache_key_buses GROUP BY bus")
        .map_err(internal)?
        .query_map([], |r| Ok((r.get(0)?, r.get::<_, i64>(1)?.max(0) as u64)))
        .map_err(internal)?
        .collect::<Result<_, _>>()
        .map_err(internal)
}

pub fn cache_overview(db: &Connection) -> Result<Vec<CacheKeyInfo>, DepotError> {
    let mut keys: Vec<CacheKeyInfo> = db
        .prepare(
            "SELECT principal, key, platform, pr, repo, state, generation, last_used_ms, destroy_started_ms
             FROM cache_keys ORDER BY principal, key, platform",
        )
        .map_err(internal)?
        .query_map([], |r| {
            Ok(CacheKeyInfo {
                principal: r.get(0)?,
                key: r.get(1)?,
                platform: r.get(2)?,
                pr: r.get::<_, Option<i64>>(3)?.map(|pr| pr.max(0) as u64),
                repo: r.get(4)?,
                state: r.get(5)?,
                generation: r.get(6)?,
                last_used_ms: r.get::<_, i64>(7)?.max(0) as u64,
                busy: false,
                destroy_started_ms: r.get::<_, Option<i64>>(8)?.map(|ms| ms.max(0) as u64),
                copies: Vec::new(),
            })
        })
        .map_err(internal)?
        .collect::<Result<_, _>>()
        .map_err(internal)?;
    let mut statement = db
        .prepare(
            "SELECT bus, volume, bytes, doomed, updated_ms FROM cache_key_buses
             WHERE principal = ?1 AND platform = ?2 AND key = ?3 ORDER BY updated_ms, bus",
        )
        .map_err(internal)?;
    for key in &mut keys {
        key.copies = statement
            .query_map(params![key.principal, key.platform, key.key], |r| {
                Ok(CacheCopy {
                    bus: r.get(0)?,
                    volume: r.get(1)?,
                    bytes: r.get::<_, Option<i64>>(2)?.unwrap_or(0).max(0) as u64,
                    doomed: r.get(3)?,
                    last_used_ms: r.get::<_, i64>(4)?.max(0) as u64,
                })
            })
            .map_err(internal)?
            .collect::<Result<_, _>>()
            .map_err(internal)?;
    }
    Ok(keys)
}

pub fn begin_destroy(
    db: &Connection,
    principal: &str,
    platform: &str,
    key: &str,
    reason: &str,
    now_ms: u64,
) -> Result<(), DepotError> {
    db.execute(
        "UPDATE cache_keys SET state = 'destroying', destroy_reason = ?4, destroy_started_ms = ?5
         WHERE principal = ?1 AND platform = ?2 AND key = ?3 AND state != 'destroying'",
        params![principal, platform, key, reason, int(now_ms)],
    )
    .map(drop)
    .map_err(internal)
}

pub fn destroying_keys(
    db: &Connection,
) -> Result<Vec<(String, String, String, String)>, DepotError> {
    db.prepare(
        "SELECT principal, platform, key, COALESCE(destroy_reason, '') FROM cache_keys WHERE state = 'destroying'",
    )
    .map_err(internal)?
    .query_map([], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)))
    .map_err(internal)?
    .collect::<Result<_, _>>()
    .map_err(internal)
}

pub fn finish_destroy(
    db: &Connection,
    principal: &str,
    platform: &str,
    key: &str,
    reason: &str,
    now_ms: u64,
) -> Result<(), DepotError> {
    forget_cache_key(db, principal, platform, key)?;
    db.execute(
        "INSERT OR REPLACE INTO cache_destroyed (principal, platform, key, reason, destroyed_ms)
         VALUES (?1, ?2, ?3, ?4, ?5)",
        params![principal, platform, key, reason, int(now_ms)],
    )
    .map(drop)
    .map_err(internal)
}

pub fn check_key_may_run(
    db: &Connection,
    principal: &str,
    platform: &str,
    key: &str,
) -> Result<(), DepotError> {
    let state: Option<String> = db
        .query_row(
            "SELECT state FROM cache_keys WHERE principal = ?1 AND platform = ?2 AND key = ?3",
            params![principal, platform, key],
            |r| r.get(0),
        )
        .optional()
        .map_err(internal)?;
    if state.as_deref() == Some("destroying") {
        return Err(DepotError::new(
            busfactory_depot_core::ErrorCode::InvalidState,
            format!("cache key {key} is being destroyed because its pull request ended; retry in a minute or submit without the key"),
        ));
    }
    let gone: Option<String> = db
        .query_row(
            "SELECT reason FROM cache_destroyed WHERE principal = ?1 AND platform = ?2 AND key = ?3",
            params![principal, platform, key],
            |r| r.get(0),
        )
        .optional()
        .map_err(internal)?;
    match gone.as_deref() {
        Some("merged") => Err(DepotError::new(
            busfactory_depot_core::ErrorCode::InvalidState,
            format!("the pull request behind cache key {key} was merged and its cache destroyed; submit without the key"),
        )),
        Some(_) => db
            .execute(
                "DELETE FROM cache_destroyed WHERE principal = ?1 AND platform = ?2 AND key = ?3",
                params![principal, platform, key],
            )
            .map(drop)
            .map_err(internal),
        None => Ok(()),
    }
}

pub fn forget_bus_copies(db: &Connection, bus: &str) -> Result<Vec<(String, String)>, DepotError> {
    let gone: Vec<(String, String)> = db
        .prepare("SELECT key, volume FROM cache_key_buses WHERE bus = ?1")
        .map_err(internal)?
        .query_map([bus], |r| Ok((r.get(0)?, r.get(1)?)))
        .map_err(internal)?
        .collect::<Result<_, _>>()
        .map_err(internal)?;
    db.execute("DELETE FROM cache_key_buses WHERE bus = ?1", [bus])
        .map_err(internal)?;
    Ok(gone)
}

pub fn mark_buses_forgotten(
    db: &Connection,
    buses: &[String],
    now_ms: u64,
) -> Result<(), DepotError> {
    for bus in buses {
        db.execute(
            "INSERT OR REPLACE INTO cache_forgotten_buses (bus, forgotten_ms) VALUES (?1, ?2)",
            params![bus, int(now_ms)],
        )
        .map_err(internal)?;
    }
    Ok(())
}

pub fn unforget_buses(db: &Connection, buses: &[String]) -> Result<(), DepotError> {
    for bus in buses {
        db.execute("DELETE FROM cache_forgotten_buses WHERE bus = ?1", [bus])
            .map_err(internal)?;
    }
    Ok(())
}

pub fn forgotten_buses(db: &Connection) -> Result<std::collections::HashSet<String>, DepotError> {
    db.prepare("SELECT bus FROM cache_forgotten_buses")
        .map_err(internal)?
        .query_map([], |r| r.get(0))
        .map_err(internal)?
        .collect::<Result<_, _>>()
        .map_err(internal)
}

pub fn forget_cache_copy(
    db: &Connection,
    principal: &str,
    platform: &str,
    key: &str,
    bus: &str,
) -> Result<(), DepotError> {
    db.execute(
        "DELETE FROM cache_key_buses WHERE principal = ?1 AND platform = ?2 AND key = ?3 AND bus = ?4",
        params![principal, platform, key, bus],
    )
    .map(drop)
    .map_err(internal)
}

pub fn forget_idle_cache_key(
    db: &Connection,
    principal: &str,
    platform: &str,
    key: &str,
    idle_before_ms: u64,
) -> Result<bool, DepotError> {
    db.execute(
        "DELETE FROM cache_keys
         WHERE principal = ?1 AND platform = ?2 AND key = ?3
           AND state != 'destroying'
           AND last_used_ms < ?4
           AND NOT EXISTS (
               SELECT 1 FROM cache_key_buses b
               WHERE b.principal = cache_keys.principal
                 AND b.platform = cache_keys.platform AND b.key = cache_keys.key)
           AND NOT EXISTS (
               SELECT 1 FROM passengers p JOIN trips t ON t.ticket_id = p.id
               WHERE p.principal = cache_keys.principal AND p.cache_key = cache_keys.key
                 AND t.finished_ms IS NULL)",
        params![principal, platform, key, int(idle_before_ms)],
    )
    .map(|deleted| deleted > 0)
    .map_err(internal)
}

pub fn forget_cache_key(
    db: &Connection,
    principal: &str,
    platform: &str,
    key: &str,
) -> Result<(), DepotError> {
    db.execute(
        "DELETE FROM cache_keys WHERE principal = ?1 AND platform = ?2 AND key = ?3",
        params![principal, platform, key],
    )
    .map(drop)
    .map_err(internal)
}

pub fn cache_holder(
    db: &Connection,
    principal: &str,
    platform: &str,
    key: &str,
) -> Result<Option<String>, DepotError> {
    db.query_row(
        "SELECT bus FROM cache_key_buses
         WHERE principal = ?1 AND platform = ?2 AND key = ?3 AND doomed = 0
         ORDER BY updated_ms DESC LIMIT 1",
        params![principal, platform, key],
        |r| r.get(0),
    )
    .optional()
    .map_err(internal)
}

pub fn settle_cache_key(
    db: &Connection,
    trip: &str,
    next: PassengerState,
    oomed: bool,
) -> Result<(), DepotError> {
    let found: Option<(String, String, String, bool, bool)> = db
        .query_row(
            "SELECT j.principal, j.cache_key, j.request, a.started_ms IS NOT NULL, a.report IS NOT NULL
             FROM trips a JOIN passengers j ON j.id = a.ticket_id
             WHERE a.id = ?1 AND j.cache_key IS NOT NULL",
            [trip],
            |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?, r.get(4)?)),
        )
        .optional()
        .map_err(internal)?;
    let Some((principal, key, request, ran, reported)) = found else {
        return Ok(());
    };
    let dirty = oomed
        || match next {
            PassengerState::TimedOut | PassengerState::Cancelled => ran,
            PassengerState::InfrastructureFailed | PassengerState::OutcomeUnknown => true,
            PassengerState::Succeeded | PassengerState::Failed => !reported,
            _ => return Ok(()),
        };
    let request: PassengerRequest = serde_json::from_str(&request).map_err(internal)?;
    let arch = request.platform.arch.as_str();
    let sql = if dirty {
        "UPDATE cache_keys SET state = 'dirty', strikes = strikes + 1
         WHERE principal = ?1 AND platform = ?2 AND key = ?3 AND state != 'destroying'"
    } else {
        "UPDATE cache_keys SET state = 'clean', strikes = 0
         WHERE principal = ?1 AND platform = ?2 AND key = ?3 AND state != 'destroying'"
    };
    db.execute(sql, params![principal, arch, key])
        .map(drop)
        .map_err(internal)
}

pub fn cache_key_start(
    db: &Connection,
    principal: &str,
    platform: &str,
    key: &str,
) -> Result<Option<(String, u32, u32)>, DepotError> {
    db.query_row(
        "SELECT state, strikes, generation FROM cache_keys
         WHERE principal = ?1 AND platform = ?2 AND key = ?3",
        params![principal, platform, key],
        |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
    )
    .optional()
    .map_err(internal)
}

pub fn note_generation(
    db: &Connection,
    principal: &str,
    platform: &str,
    key: &str,
    generation: u32,
) -> Result<(), DepotError> {
    db.execute(
        "UPDATE cache_keys SET generation = MAX(generation, ?4)
         WHERE principal = ?1 AND platform = ?2 AND key = ?3",
        params![principal, platform, key, generation],
    )
    .map(drop)
    .map_err(internal)
}

pub fn set_cooling(db: &Connection, bus: &str, until_ms: u64) -> Result<(), DepotError> {
    db.execute(
        "INSERT INTO cooling (bus, until_ms) VALUES (?1, ?2)
         ON CONFLICT (bus) DO UPDATE SET until_ms = excluded.until_ms",
        params![bus, int(until_ms)],
    )
    .map(drop)
    .map_err(internal)
}

pub fn cooling(
    db: &Connection,
    now_ms: u64,
) -> Result<std::collections::HashMap<String, u64>, DepotError> {
    let mut statement = db
        .prepare("SELECT bus, until_ms FROM cooling WHERE until_ms > ?1")
        .map_err(internal)?;
    let rows = statement
        .query_map([int(now_ms)], |r| {
            Ok((r.get::<_, String>(0)?, r.get::<_, i64>(1)?))
        })
        .map_err(internal)?;
    rows.map(|row| {
        row.map(|(bus, until)| (bus, until.max(0) as u64))
            .map_err(internal)
    })
    .collect()
}

pub fn set_leftover(db: &Connection, trip: &str, note: Option<&str>) -> Result<(), DepotError> {
    db.execute(
        "UPDATE trips SET leftover_note = ?2 WHERE id = ?1",
        params![trip, note],
    )
    .map(drop)
    .map_err(internal)
}

pub fn leftover_notes(db: &Connection) -> Result<Vec<(String, String)>, DepotError> {
    let mut statement = db
        .prepare("SELECT id, leftover_note FROM trips WHERE leftover_note IS NOT NULL")
        .map_err(internal)?;
    let rows = statement
        .query_map([], |r| Ok((r.get(0)?, r.get(1)?)))
        .map_err(internal)?;
    rows.collect::<Result<_, _>>().map_err(internal)
}

pub fn report(db: &Connection, trip: &str) -> Result<Option<FinalReport>, DepotError> {
    db.query_row("SELECT report FROM trips WHERE id = ?1", [trip], |r| {
        r.get::<_, Option<String>>(0)
    })
    .map_err(internal)?
    .map(|text| serde_json::from_str(&text).map_err(internal))
    .transpose()
}

pub(crate) fn set_request(
    db: &Connection,
    passenger: TicketId,
    request: &PassengerRequest,
) -> Result<(), DepotError> {
    db.execute(
        "UPDATE passengers SET request = ?2 WHERE id = ?1",
        params![
            passenger.to_string(),
            serde_json::to_string(request).map_err(internal)?
        ],
    )
    .map(drop)
    .map_err(internal)
}

const STARVED_PERCENT: u32 = 50;

pub(crate) fn was_starved(report: &FinalReport) -> bool {
    report.termination == Termination::MemoryStarved
        || report.memory_stall_percent.unwrap_or(0) >= STARVED_PERCENT
}

pub(crate) fn measured_peak(report: &FinalReport) -> Option<u64> {
    report
        .peak_anon_bytes
        .filter(|_| !report.oom_killed)
        .or(report.peak_memory_bytes)
}

pub struct ClassRuns {
    pub peaks: Vec<u64>,
    pub starved: Vec<u32>,
    pub measured: Vec<u64>,
    pub floor: Option<u64>,
}

pub fn recent_runs(
    db: &Connection,
    principal: &str,
    like: &PassengerRequest,
    limit: usize,
) -> Result<ClassRuns, DepotError> {
    let like_keys: Vec<String> = like
        .arms()
        .iter()
        .map(PassengerRequest::similarity_key)
        .collect();
    let mut statement = db
        .prepare(
            "SELECT j.request, a.report FROM passengers j JOIN trips a ON a.id = j.trip_id
             WHERE j.principal = ?1 AND a.report IS NOT NULL
             ORDER BY a.finished_ms DESC, a.id DESC LIMIT 400",
        )
        .map_err(internal)?;
    let rows = statement
        .query_map([principal], |r| {
            Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?))
        })
        .map_err(internal)?;
    let mut runs = ClassRuns {
        peaks: Vec::new(),
        starved: Vec::new(),
        measured: Vec::new(),
        floor: None,
    };
    for row in rows {
        let (request, report) = row.map_err(internal)?;
        let (Ok(request), Ok(report)) = (
            serde_json::from_str::<PassengerRequest>(&request),
            serde_json::from_str::<FinalReport>(&report),
        ) else {
            continue;
        };
        let same = like_keys.contains(&request.similarity_key());
        if same && (was_starved(&report) || report.oom_killed) {
            runs.floor = runs.floor.max(Some(request.resources.memory_bytes));
        }
        if same && was_starved(&report) {
            runs.starved.push(report.memory_stall_percent.unwrap_or(0));
        } else if let (true, Some(peak)) = (same, measured_peak(&report)) {
            runs.peaks.push(peak);
            if !report.oom_killed {
                runs.measured.push(peak);
            }
        }
        if runs.peaks.len() + runs.starved.len() == limit {
            break;
        }
    }
    Ok(runs)
}

const FINISHED_RUNS_SQL: &str = "SELECT j.principal, j.request, a.finished_ms - a.started_ms,
            j.estimate_seconds, j.estimate_source
     FROM trips a JOIN passengers j ON j.id = a.ticket_id
     WHERE a.finished_ms IS NOT NULL AND a.finished_ms >= ?1 AND a.started_ms IS NOT NULL
       AND a.state IN ('succeeded', 'timed_out')";

pub struct FinishedRun {
    pub principal: String,
    pub request: PassengerRequest,
    pub run_s: f64,
    pub estimate_seconds: Option<u64>,
    pub estimate_source: Option<String>,
}

pub fn finished_runs(db: &Connection, since_ms: u64) -> Result<Vec<FinishedRun>, DepotError> {
    let mut statement = db.prepare(FINISHED_RUNS_SQL).map_err(internal)?;
    let rows = statement
        .query_map([int(since_ms)], |r| {
            Ok((
                r.get::<_, String>(0)?,
                r.get::<_, String>(1)?,
                r.get::<_, i64>(2)?,
                r.get::<_, Option<i64>>(3)?,
                r.get::<_, Option<String>>(4)?,
            ))
        })
        .map_err(internal)?;
    let mut found = Vec::new();
    for row in rows {
        let (principal, request, ran_ms, estimate, source) = row.map_err(internal)?;
        if let Ok(request) = serde_json::from_str::<PassengerRequest>(&request) {
            found.push(FinishedRun {
                principal,
                request,
                run_s: ran_ms.max(0) as f64 / 1000.0,
                estimate_seconds: estimate.map(|s| u64::try_from(s).unwrap_or(0)),
                estimate_source: source,
            });
        }
    }
    Ok(found)
}

pub fn parcels(db: &Connection, trip: &str) -> Result<Vec<ParcelInfo>, DepotError> {
    let mut statement = db
        .prepare("SELECT id, name, size, sha256 FROM parcels WHERE trip_id = ?1 ORDER BY name")
        .map_err(internal)?;
    let rows = statement
        .query_map([trip], |r| {
            Ok(ParcelInfo {
                id: r.get(0)?,
                name: r.get(1)?,
                size: u64::try_from(r.get::<_, i64>(2)?).unwrap_or(0),
                sha256: r.get(3)?,
            })
        })
        .map_err(internal)?;
    rows.collect::<Result<_, _>>().map_err(internal)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_journal_from_before_the_estimate_columns_gets_them_at_open_and_old_rows_read_null_981() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("journal.sqlite");
        let ticket = TicketId::new();
        let trip = busfactory_depot_core::TripId::new();
        {
            let db = open(&path, "p").unwrap();
            for column in ["estimate_seconds", "estimate_source"] {
                let _ = db.execute(&format!("ALTER TABLE passengers DROP COLUMN {column}"), []);
            }
            db.execute(
                "INSERT INTO passengers (id, principal, idempotency_key, request, trip_id, created_ms) VALUES (?1, 'ci', 'k', '{\"argv\":[\"x\"],\"image\":\"i\",\"resources\":{\"nano_cpus\":1,\"memory_bytes\":1},\"execution_timeout_seconds\":60,\"idempotency_key\":\"k\"}', ?2, 1)",
                params![ticket.to_string(), trip.to_string()],
            )
            .unwrap();
            db.execute(
                "INSERT INTO trips (id, ticket_id, number, state, created_ms, updated_ms) VALUES (?2, ?1, 1, 'queued', 1, 1)",
                params![ticket.to_string(), trip.to_string()],
            )
            .unwrap();
            let version: u32 = db
                .pragma_query_value(None, "user_version", |r| r.get(0))
                .unwrap();
            assert_eq!(version, 102);
        }
        let db = open(&path, "p").unwrap();
        let columns: i64 = db
            .query_row(
                "SELECT COUNT(*) FROM pragma_table_info('passengers') WHERE name IN ('estimate_seconds', 'estimate_source')",
                [],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(columns, 2);
        let version: u32 = db
            .pragma_query_value(None, "user_version", |r| r.get(0))
            .unwrap();
        assert_eq!(version, 102);
        let old = passenger(&db, ticket).unwrap().unwrap();
        assert_eq!(old.passenger.estimate_seconds, None);
        assert_eq!(old.passenger.estimate_source, None);
    }

    #[test]
    fn a_run_stopped_for_a_pinned_passenger_is_not_a_run_time_sample_982() {
        let dir = tempfile::tempdir().unwrap();
        let db = open(&dir.path().join("journal.sqlite"), "p").unwrap();
        for (n, intent) in [(0, None), (1, Some("pin_stop"))] {
            let ticket = TicketId::new();
            let trip = busfactory_depot_core::TripId::new();
            db.execute(
                "INSERT INTO passengers (id, principal, idempotency_key, request, trip_id, created_ms) VALUES (?1, 'ci', ?3, '{\"argv\":[\"x\"],\"image\":\"i\",\"resources\":{\"nano_cpus\":1,\"memory_bytes\":1},\"execution_timeout_seconds\":60,\"idempotency_key\":\"k\"}', ?2, 1)",
                params![ticket.to_string(), trip.to_string(), format!("k{n}")],
            )
            .unwrap();
            db.execute(
                "INSERT INTO trips (id, ticket_id, number, state, created_ms, updated_ms, started_ms, finished_ms, intent) VALUES (?2, ?1, 1, 'timed_out', 1, 1, 1000, 9000, ?3)",
                params![ticket.to_string(), trip.to_string(), intent],
            )
            .unwrap();
        }
        assert_eq!(finished_runs(&db, 0).unwrap().len(), 1);
    }

    #[test]
    fn the_run_time_query_reads_through_the_trips_finished_index_981() {
        let dir = tempfile::tempdir().unwrap();
        let db = open(&dir.path().join("journal.sqlite"), "p").unwrap();
        let mut statement = db
            .prepare(&format!("EXPLAIN QUERY PLAN {FINISHED_RUNS_SQL}"))
            .unwrap();
        let plan: Vec<String> = statement
            .query_map([0i64], |r| r.get::<_, String>(3))
            .unwrap()
            .map(Result::unwrap)
            .collect();
        assert!(
            plan.iter().any(|line| line.contains("trips_finished")),
            "{plan:?}"
        );
    }

    #[test]
    fn readers_see_commits_and_never_wait_for_an_open_write_666() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("journal.sqlite");
        let mut writer = open(&path, "p").unwrap();
        let readers = Readers::new(&path).unwrap();
        let count = |db: &Connection| -> i64 {
            db.query_row("SELECT COUNT(*) FROM meta", [], |r| r.get(0))
                .unwrap()
        };
        let before = count(&readers.get().unwrap());
        let tx = writer.transaction().unwrap();
        tx.execute("INSERT INTO meta (key, value) VALUES ('x', '1')", [])
            .unwrap();
        let (first, second) = (readers.get().unwrap(), readers.get().unwrap());
        assert_eq!(count(&first), before);
        assert_eq!(count(&second), before);
        tx.commit().unwrap();
        assert_eq!(count(&first), before + 1);
        drop((first, second));
        let held: Vec<_> = (0..IDLE_READERS + 3)
            .map(|_| readers.get().unwrap())
            .collect();
        drop(held);
        assert_eq!(readers.idle.lock().unwrap().len(), IDLE_READERS);
    }

    #[test]
    fn a_journal_of_thirteen_thousand_passengers_migrates_to_102_in_seconds_966() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("journal.sqlite");
        {
            let db = Connection::open(&path).unwrap();
            db.execute_batch(BASELINE).unwrap();
            db.execute("INSERT INTO meta (key, value) VALUES ('fleet', 'p')", [])
                .unwrap();
            db.execute_batch("BEGIN").unwrap();
            let request = format!("{{\"argv\":[\"{}\"]}}", "x".repeat(700));
            for n in 0..13_000 {
                db.execute(
                    "INSERT INTO passengers (id, principal, idempotency_key, request, trip_id, created_ms) VALUES (?1, 'ci', ?1, ?2, ?1, 1)",
                    params![format!("j{n}"), request],
                )
                .unwrap();
                db.execute(
                    "INSERT INTO trips (id, ticket_id, number, state, created_ms, updated_ms, finished_ms) VALUES (?1, ?1, 1, 'succeeded', 1, 1, 2)",
                    params![format!("j{n}")],
                )
                .unwrap();
            }
            db.execute_batch("COMMIT").unwrap();
            db.pragma_update(None, "user_version", BASELINE_VERSION)
                .unwrap();
        }
        let started = std::time::Instant::now();
        let db = open(&path, "p").unwrap();
        let took = started.elapsed();
        eprintln!("migration of 13000 passengers took {took:?}");
        let version: u32 = db
            .pragma_query_value(None, "user_version", |r| r.get(0))
            .unwrap();
        assert_eq!(version, 102);
        let defaulted: i64 = db
            .query_row(
                "SELECT COUNT(*) FROM passengers WHERE queue = 'default'",
                [],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(defaulted, 13_000);
    }

    #[test]
    fn an_unchanged_reason_is_not_written_again_674() {
        let dir = tempfile::tempdir().unwrap();
        let db = open(&dir.path().join("journal.sqlite"), "p").unwrap();
        db.execute(
            "INSERT INTO passengers (id, principal, idempotency_key, request, trip_id, created_ms) VALUES ('j', 'ci', 'k', '{}', 'a', 1)",
            [],
        )
        .unwrap();
        db.execute(
            "INSERT INTO trips (id, ticket_id, number, state, created_ms, updated_ms) VALUES ('a', 'j', 1, 'cancel_requested', 1, 1)",
            [],
        )
        .unwrap();
        note_reason(&db, "a", "stop not confirmed").unwrap();
        let before = db.total_changes();
        note_reason(&db, "a", "stop not confirmed").unwrap();
        assert_eq!(db.total_changes(), before);
        note_reason(&db, "a", "stop not confirmed on another bus").unwrap();
        assert_eq!(db.total_changes(), before + 1);
    }

    #[test]
    fn a_stored_sequence_is_clamped_to_the_last_complete_line_in_the_file() {
        let dir = tempfile::tempdir().unwrap();
        let db = Connection::open_in_memory().unwrap();
        db.execute_batch(
            "CREATE TABLE trips (id TEXT, log_seq INTEGER NOT NULL DEFAULT 0, purged INTEGER NOT NULL DEFAULT 0);
             INSERT INTO trips (id, log_seq) VALUES ('a', 3), ('b', 2), ('c', 4);",
        )
        .unwrap();
        let chunk = |seq| LogChunk {
            seq,
            stream: LogStream::Stdout,
            data: format!("line {seq}\n"),
            at_ms: 0,
        };
        let sync = |trip: &str, upto: u64| {
            let tx = Connection::open_in_memory().unwrap();
            tx.execute_batch("CREATE TABLE trips (id TEXT, log_seq INTEGER DEFAULT 0)")
                .unwrap();
            for seq in 1..=upto {
                tx.execute("INSERT INTO trips (id) VALUES (?1)", [trip])
                    .unwrap();
                add_log(&tx, dir.path(), trip, &chunk(seq)).unwrap();
            }
        };
        sync("a", 3);
        sync("b", 2);
        let torn = dir.path().join("logs").join("a.jsonl");
        let mut bytes = std::fs::read(&torn).unwrap();
        bytes.truncate(bytes.len() - 4);
        std::fs::write(&torn, bytes).unwrap();

        clamp_logs(&db, dir.path()).unwrap();

        let stored = |id: &str| -> i64 {
            db.query_row("SELECT log_seq FROM trips WHERE id = ?1", [id], |r| {
                r.get(0)
            })
            .unwrap()
        };
        assert_eq!(stored("a"), 2);
        assert_eq!(stored("b"), 2);
        assert_eq!(stored("c"), 0);
        let text = std::fs::read_to_string(&torn).unwrap();
        assert!(text.ends_with('\n'));
        assert_eq!(text.lines().count(), 2);
    }

    #[test]
    fn a_duplicate_line_from_a_crash_between_append_and_commit_is_skipped_not_cut_at() {
        let dir = tempfile::tempdir().unwrap();
        let db = Connection::open_in_memory().unwrap();
        db.execute_batch(
            "CREATE TABLE trips (id TEXT, log_seq INTEGER NOT NULL DEFAULT 0, purged INTEGER NOT NULL DEFAULT 0);
             INSERT INTO trips (id, log_seq) VALUES ('a', 3);",
        )
        .unwrap();
        let line = |seq: u64| {
            let chunk = LogChunk {
                seq,
                stream: LogStream::Stdout,
                data: format!("line {seq}\n"),
                at_ms: 0,
            };
            format!("{}\n", serde_json::to_string(&chunk).unwrap())
        };
        let text: String = [1, 2, 2, 3].into_iter().map(line).collect();
        std::fs::create_dir_all(dir.path().join("logs")).unwrap();
        let file = dir.path().join("logs").join("a.jsonl");
        std::fs::write(&file, &text).unwrap();

        clamp_logs(&db, dir.path()).unwrap();

        let stored: i64 = db
            .query_row("SELECT log_seq FROM trips WHERE id = 'a'", [], |r| r.get(0))
            .unwrap();
        assert_eq!(stored, 3);
        assert_eq!(std::fs::read_to_string(&file).unwrap(), text);
        assert_eq!(read_log_file(dir.path(), "a").len(), 3);
    }

    #[test]
    fn a_102_journal_gains_the_repo_column_at_open_without_a_version_bump_1023() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("journal.sqlite");
        drop(open(&path, "p").unwrap());
        Connection::open(&path)
            .unwrap()
            .execute_batch(
                "ALTER TABLE passengers DROP COLUMN git_repo;
                 PRAGMA user_version = 102;",
            )
            .unwrap();
        drop(open(&path, "p").unwrap());
        drop(open(&path, "p").unwrap());
        let db = Connection::open(&path).unwrap();
        let version: u32 = db
            .pragma_query_value(None, "user_version", |r| r.get(0))
            .unwrap();
        assert_eq!(version, 102);
        let columns: i64 = db
            .query_row(
                "SELECT COUNT(*) FROM pragma_table_info('passengers') WHERE name = 'git_repo'",
                [],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(columns, 1);
        db.execute(
            "INSERT INTO passengers (id, principal, idempotency_key, request, trip_id, created_ms)
             VALUES ('j', 'ci', 'k', '{}', 'a', 1)",
            [],
        )
        .unwrap();
    }
}
