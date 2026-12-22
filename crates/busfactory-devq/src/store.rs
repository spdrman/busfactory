//! The coordinator's journal: jobs, attempts, events, retained output and staged snapshots, in one
//! SQLite file (WAL, full sync, so an id that was returned survives a kill).

use std::path::Path;

use busfactory_devq_core::api::ArtifactInfo;
use busfactory_devq_core::report::{FinalReport, LogChunk, LogStream, Termination};
use busfactory_devq_core::{
    AttemptStatus, DevqError, ErrorCode, JobId, JobRequest, JobState, JobStatus,
};
use rusqlite::{params, Connection, OptionalExtension, Row};

/// Applied in order; `user_version` is how many have run. Add, never edit.
const MIGRATIONS: &[&str] = &["
    CREATE TABLE meta (key TEXT PRIMARY KEY, value TEXT NOT NULL);
    CREATE TABLE jobs (
        id TEXT PRIMARY KEY,
        principal TEXT NOT NULL,
        idempotency_key TEXT NOT NULL,
        request TEXT NOT NULL,
        attempt_id TEXT NOT NULL,
        created_ms INTEGER NOT NULL,
        UNIQUE (principal, idempotency_key)
    );
    CREATE TABLE attempts (
        id TEXT PRIMARY KEY,
        job_id TEXT NOT NULL REFERENCES jobs (id),
        number INTEGER NOT NULL,
        state TEXT NOT NULL,
        reason TEXT,
        worker_id TEXT,
        created_ms INTEGER NOT NULL,
        updated_ms INTEGER NOT NULL,
        started_ms INTEGER,
        finished_ms INTEGER,
        outcome TEXT,
        confirmed INTEGER NOT NULL DEFAULT 0,
        logs_truncated INTEGER NOT NULL DEFAULT 0,
        UNIQUE (job_id, number)
    );
    CREATE TABLE events (
        id TEXT PRIMARY KEY,
        attempt_id TEXT NOT NULL,
        at_ms INTEGER NOT NULL,
        state TEXT NOT NULL,
        reason TEXT
    );
    CREATE TABLE logs (
        attempt_id TEXT NOT NULL,
        seq INTEGER NOT NULL,
        stream TEXT NOT NULL,
        data TEXT NOT NULL,
        at_ms INTEGER NOT NULL,
        PRIMARY KEY (attempt_id, seq)
    );
    CREATE TABLE snapshots (digest TEXT PRIMARY KEY, bytes INTEGER NOT NULL, created_ms INTEGER NOT NULL);
", "
    ALTER TABLE attempts ADD COLUMN report TEXT;
    ALTER TABLE attempts ADD COLUMN log_bytes INTEGER NOT NULL DEFAULT 0;
    ALTER TABLE attempts ADD COLUMN purged INTEGER NOT NULL DEFAULT 0;
    CREATE TABLE artifacts (
        attempt_id TEXT NOT NULL,
        id TEXT NOT NULL,
        name TEXT NOT NULL,
        size INTEGER NOT NULL,
        sha256 TEXT NOT NULL,
        PRIMARY KEY (attempt_id, id)
    );
", "
    ALTER TABLE attempts ADD COLUMN gone INTEGER NOT NULL DEFAULT 0;
", "
    CREATE TABLE nodes (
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
", "
    ALTER TABLE attempts ADD COLUMN freed_bytes INTEGER;
", "
    CREATE TABLE audit (
        id INTEGER PRIMARY KEY AUTOINCREMENT,
        at_ms INTEGER NOT NULL,
        actor TEXT NOT NULL,
        kind TEXT NOT NULL,
        subject TEXT NOT NULL,
        detail TEXT NOT NULL
    );
    CREATE INDEX audit_at ON audit (at_ms);
", "
    CREATE TABLE roster (
        hostname TEXT PRIMARY KEY COLLATE NOCASE,
        standing TEXT NOT NULL,
        why TEXT NOT NULL,
        actor TEXT NOT NULL,
        at_ms INTEGER NOT NULL
    );
", "
    ALTER TABLE attempts ADD COLUMN leftover_note TEXT;
", "
    ALTER TABLE attempts ADD COLUMN intent TEXT;
    CREATE TABLE cooling (worker TEXT PRIMARY KEY, until_ms INTEGER NOT NULL);
"];

/// A job's current attempt joined to the job, in the order [`job_row`] reads.
const SELECT_JOB: &str = "SELECT j.id, j.principal, j.request, j.created_ms,
    a.id, a.number, a.state, a.reason, a.worker_id, a.created_ms, a.updated_ms,
    a.started_ms, a.finished_ms, a.outcome, a.confirmed, a.report, a.freed_bytes, a.leftover_note
    FROM jobs j JOIN attempts a ON a.id = j.attempt_id";

/// A job and whether the backend has been seen to hold its current attempt.
pub struct Record {
    pub job: JobStatus,
    pub confirmed: bool,
}

pub fn internal(e: impl std::fmt::Display) -> DevqError {
    DevqError::new(ErrorCode::Internal, format!("journal: {e}"))
}

pub fn open_reader(path: &Path) -> Result<Connection, DevqError> {
    let db = Connection::open_with_flags(
        path,
        rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY | rusqlite::OpenFlags::SQLITE_OPEN_NO_MUTEX,
    )
    .map_err(internal)?;
    db.busy_timeout(std::time::Duration::from_secs(5))
        .map_err(internal)?;
    Ok(db)
}

pub fn open(path: &Path, pool: &str) -> Result<Connection, DevqError> {
    let mut db = Connection::open(path).map_err(internal)?;
    db.busy_timeout(std::time::Duration::from_secs(5))
        .map_err(internal)?;
    db.pragma_update(None, "journal_mode", "WAL")
        .map_err(internal)?;
    db.pragma_update(None, "synchronous", "FULL")
        .map_err(internal)?;
    db.pragma_update(None, "foreign_keys", true)
        .map_err(internal)?;
    let done: u32 = db
        .pragma_query_value(None, "user_version", |r| r.get(0))
        .map_err(internal)?;
    if done as usize > MIGRATIONS.len() {
        return Err(DevqError::new(
            ErrorCode::InvalidConfig,
            format!("{} was written by a newer devq", path.display()),
        ));
    }
    for (run, sql) in (1u32..).zip(MIGRATIONS).skip(done as usize) {
        let tx = db.transaction().map_err(internal)?;
        tx.execute_batch(sql).map_err(internal)?;
        tx.pragma_update(None, "user_version", run)
            .map_err(internal)?;
        tx.commit().map_err(internal)?;
    }
    db.execute(
        "INSERT OR IGNORE INTO meta (key, value) VALUES ('pool', ?1)",
        [pool],
    )
    .map_err(internal)?;
    let owner: String = db
        .query_row("SELECT value FROM meta WHERE key = 'pool'", [], |r| {
            r.get(0)
        })
        .map_err(internal)?;
    if owner != pool {
        return Err(DevqError::new(
            ErrorCode::InvalidConfig,
            format!("this state directory belongs to pool {owner:?}, not {pool:?}"),
        ));
    }
    Ok(db)
}

/// Milliseconds and counters are far below `i64::MAX`; SQLite has no unsigned integers.
pub fn int(v: u64) -> i64 {
    i64::try_from(v).unwrap_or(i64::MAX)
}

fn job_row(r: &Row<'_>) -> rusqlite::Result<Record> {
    fn bad(e: impl std::error::Error + Send + Sync + 'static) -> rusqlite::Error {
        rusqlite::Error::FromSqlConversionFailure(0, rusqlite::types::Type::Text, Box::new(e))
    }
    let ms = |i: usize| r.get::<_, i64>(i).map(|v| u64::try_from(v).unwrap_or(0));
    let maybe_ms = |i: usize| {
        r.get::<_, Option<i64>>(i)
            .map(|v| v.map(|v| u64::try_from(v).unwrap_or(0)))
    };
    let state: JobState = r.get::<_, String>(6)?.parse().map_err(bad)?;
    let request: JobRequest = serde_json::from_str(&r.get::<_, String>(2)?).map_err(bad)?;
    let outcome = r
        .get::<_, Option<String>>(13)?
        .map(|o| serde_json::from_str(&o))
        .transpose()
        .map_err(bad)?;
    let report: Option<FinalReport> = r
        .get::<_, Option<String>>(15)?
        .and_then(|text| serde_json::from_str(&text).ok());
    Ok(Record {
        job: JobStatus {
            id: r.get::<_, String>(0)?.parse().map_err(bad)?,
            state,
            reason: r.get(7)?,
            attempt: AttemptStatus {
                id: r.get::<_, String>(4)?.parse().map_err(bad)?,
                number: r.get(5)?,
                state,
                worker_id: r.get(8)?,
                created_at_ms: ms(9)?,
                started_at_ms: maybe_ms(11)?,
                finished_at_ms: maybe_ms(12)?,
                outcome,
                peak_memory_bytes: report.as_ref().and_then(|r| r.peak_memory_bytes),
                cpu_usec: report.as_ref().and_then(|r| r.cpu_usec),
                freed_bytes: r.get::<_, Option<i64>>(16)?.map(|b| u64::try_from(b).unwrap_or(0)),
                leftover_note: r.get(17)?,
            },
            request,
            principal: r.get(1)?,
            created_at_ms: ms(3)?,
            updated_at_ms: ms(10)?,
            hint: None,
            placement: None,
        },
        confirmed: r.get(14)?,
    })
}

pub fn job(db: &Connection, id: JobId) -> Result<Option<Record>, DevqError> {
    db.query_row(
        &format!("{SELECT_JOB} WHERE j.id = ?1"),
        [id.to_string()],
        job_row,
    )
    .optional()
    .map_err(internal)
}

pub fn job_by_key(
    db: &Connection,
    principal: &str,
    key: &str,
) -> Result<Option<Record>, DevqError> {
    db.query_row(
        &format!("{SELECT_JOB} WHERE j.principal = ?1 AND j.idempotency_key = ?2"),
        [principal, key],
        job_row,
    )
    .optional()
    .map_err(internal)
}

/// Newest first. `principal` limits the answer to one owner.
pub fn list(
    db: &Connection,
    principal: Option<&str>,
    query: &busfactory_devq_core::api::ListQuery,
    limit: u32,
) -> Result<Vec<JobStatus>, DevqError> {
    let sql = format!(
        "{SELECT_JOB}
         WHERE (?1 IS NULL OR j.principal = ?1)
           AND (?2 IS NULL OR a.state = ?2)
           AND (?3 IS NULL OR json_extract(j.request, '$.project') = ?3)
           AND (?4 IS NULL OR json_extract(j.request, '$.agent') = ?4)
           AND (?5 IS NULL OR j.id < ?5)
         ORDER BY j.id DESC LIMIT ?6"
    );
    let mut statement = db.prepare(&sql).map_err(internal)?;
    let rows = statement
        .query_map(
            params![
                principal,
                query.state.map(JobState::as_str),
                query.project,
                query.agent,
                query.cursor.map(|c| c.to_string()),
                limit,
            ],
            job_row,
        )
        .map_err(internal)?;
    rows.map(|r| r.map(|r| r.job))
        .collect::<Result<_, _>>()
        .map_err(internal)
}

/// Current attempts in any of `states`, oldest attempt first: the dispatch order. One marked `gone`
/// (unknown, and the pool holds nothing of it any more) is left out: there is nothing to follow and
/// it takes no slot.
pub fn in_states(db: &Connection, states: &[JobState]) -> Result<Vec<Record>, DevqError> {
    let marks = vec!["?"; states.len()].join(",");
    let mut statement = db
        .prepare(&format!(
            "{SELECT_JOB} WHERE a.state IN ({marks}) AND a.gone = 0 ORDER BY a.id"
        ))
        .map_err(internal)?;
    let rows = statement
        .query_map(
            rusqlite::params_from_iter(states.iter().map(|s| s.as_str())),
            job_row,
        )
        .map_err(internal)?;
    rows.collect::<Result<_, _>>().map_err(internal)
}

/// The output kept after `cursor`, at most `max_bytes` of it (one chunk always goes out, so a small
/// page cannot stall a reader), the number of the last chunk there is, and whether any was dropped.
pub fn logs(
    db: &Connection,
    attempt: &str,
    cursor: u64,
    max_bytes: usize,
) -> Result<(Vec<LogChunk>, u64, bool), DevqError> {
    let mut statement = db
        .prepare(
            "SELECT seq, stream, data, at_ms FROM logs WHERE attempt_id = ?1 AND seq > ?2 ORDER BY seq",
        )
        .map_err(internal)?;
    let rows = statement
        .query_map(params![attempt, int(cursor)], |r| {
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
    let mut page: Vec<LogChunk> = Vec::new();
    let mut left = max_bytes;
    for chunk in rows {
        let chunk = chunk.map_err(internal)?;
        if chunk.data.len() > left && !page.is_empty() {
            break;
        }
        left = left.saturating_sub(chunk.data.len());
        page.push(chunk);
    }
    let truncated = db
        .query_row(
            "SELECT logs_truncated FROM attempts WHERE id = ?1",
            [attempt],
            |r| r.get(0),
        )
        .map_err(internal)?;
    Ok((page, last_log(db, attempt)?, truncated))
}

pub fn entered_ms(db: &Connection, attempt: &str, state: JobState) -> Result<Option<u64>, DevqError> {
    db.query_row(
        "SELECT MAX(at_ms) FROM events WHERE attempt_id = ?1 AND state = ?2",
        params![attempt, state.as_str()],
        |r| r.get::<_, Option<i64>>(0),
    )
    .map(|v| v.map(|v| u64::try_from(v).unwrap_or(0)))
    .map_err(internal)
}

/// The number of the last chunk kept for an attempt; 0 when there is none.
pub fn last_log(db: &Connection, attempt: &str) -> Result<u64, DevqError> {
    db.query_row(
        "SELECT COALESCE(MAX(seq), 0) FROM logs WHERE attempt_id = ?1",
        [attempt],
        |r| r.get::<_, i64>(0),
    )
    .map(|v| u64::try_from(v).unwrap_or(0))
    .map_err(internal)
}

pub fn add_log(db: &Connection, attempt: &str, chunk: &LogChunk) -> Result<(), DevqError> {
    let stream = match chunk.stream {
        LogStream::Stdout => "stdout",
        LogStream::Stderr => "stderr",
    };
    db.execute(
        "INSERT OR IGNORE INTO logs (attempt_id, seq, stream, data, at_ms) VALUES (?1, ?2, ?3, ?4, ?5)",
        params![attempt, int(chunk.seq), stream, chunk.data, int(chunk.at_ms)],
    )
    .map_err(internal)?;
    Ok(())
}

pub fn set_freed(db: &Connection, attempt: &str, bytes: u64) -> Result<(), DevqError> {
    db.execute(
        "UPDATE attempts SET freed_bytes = ?2 WHERE id = ?1",
        params![attempt, int(bytes)],
    )
    .map(drop)
    .map_err(internal)
}

pub fn intent(db: &Connection, attempt: &str) -> Result<Option<String>, DevqError> {
    db.query_row("SELECT intent FROM attempts WHERE id = ?1", [attempt], |r| r.get(0))
        .map_err(internal)
}

pub fn keep_intent(db: &Connection, attempt: &str, intent: &str) -> Result<(), DevqError> {
    db.execute(
        "UPDATE attempts SET intent = COALESCE(intent, ?2) WHERE id = ?1",
        params![attempt, intent],
    )
    .map(drop)
    .map_err(internal)
}

pub fn note_doubtful(db: &Connection, attempt: &str, node: &str) -> Result<(), DevqError> {
    db.execute(
        "UPDATE attempts SET intent = intent || '|doubtful:' || ?2
         WHERE id = ?1 AND intent IS NOT NULL AND instr(intent, '|') = 0",
        params![attempt, node],
    )
    .map(drop)
    .map_err(internal)
}

pub fn set_cooling(db: &Connection, worker: &str, until_ms: u64) -> Result<(), DevqError> {
    db.execute(
        "INSERT INTO cooling (worker, until_ms) VALUES (?1, ?2)
         ON CONFLICT (worker) DO UPDATE SET until_ms = excluded.until_ms",
        params![worker, int(until_ms)],
    )
    .map(drop)
    .map_err(internal)
}

pub fn cooling(db: &Connection, now_ms: u64) -> Result<std::collections::HashMap<String, u64>, DevqError> {
    let mut statement = db
        .prepare("SELECT worker, until_ms FROM cooling WHERE until_ms > ?1")
        .map_err(internal)?;
    let rows = statement
        .query_map([int(now_ms)], |r| Ok((r.get::<_, String>(0)?, r.get::<_, i64>(1)?)))
        .map_err(internal)?;
    rows.map(|row| row.map(|(worker, until)| (worker, until.max(0) as u64)).map_err(internal))
        .collect()
}

pub fn set_leftover(db: &Connection, attempt: &str, note: Option<&str>) -> Result<(), DevqError> {
    db.execute("UPDATE attempts SET leftover_note = ?2 WHERE id = ?1", params![attempt, note])
        .map(drop)
        .map_err(internal)
}

pub fn leftover_notes(db: &Connection) -> Result<Vec<(String, String)>, DevqError> {
    let mut statement = db
        .prepare("SELECT id, leftover_note FROM attempts WHERE leftover_note IS NOT NULL")
        .map_err(internal)?;
    let rows = statement.query_map([], |r| Ok((r.get(0)?, r.get(1)?))).map_err(internal)?;
    rows.collect::<Result<_, _>>().map_err(internal)
}

pub fn report(db: &Connection, attempt: &str) -> Result<Option<FinalReport>, DevqError> {
    db.query_row(
        "SELECT report FROM attempts WHERE id = ?1",
        [attempt],
        |r| r.get::<_, Option<String>>(0),
    )
    .map_err(internal)?
    .map(|text| serde_json::from_str(&text).map_err(internal))
    .transpose()
}

const STARVED_PERCENT: u32 = 50;

pub fn recent_peaks(
    db: &Connection,
    principal: &str,
    like: &JobRequest,
    limit: usize,
) -> Result<(Vec<u64>, Vec<u32>), DevqError> {
    let words = |r: &JobRequest| r.argv.iter().take(2).cloned().collect::<Vec<_>>();
    let mut statement = db
        .prepare(
            "SELECT j.request, a.report FROM jobs j JOIN attempts a ON a.id = j.attempt_id
             WHERE j.principal = ?1 AND a.report IS NOT NULL
             ORDER BY a.finished_ms DESC, a.id DESC LIMIT 400",
        )
        .map_err(internal)?;
    let rows = statement
        .query_map([principal], |r| {
            Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?))
        })
        .map_err(internal)?;
    let (mut peaks, mut starved) = (Vec::new(), Vec::new());
    for row in rows {
        let (request, report) = row.map_err(internal)?;
        let (Ok(request), Ok(report)) = (
            serde_json::from_str::<JobRequest>(&request),
            serde_json::from_str::<FinalReport>(&report),
        ) else {
            continue;
        };
        let same = request.profile == like.profile
            && request.image == like.image
            && words(&request) == words(like);
        let stalled = report.memory_stall_percent.unwrap_or(0);
        let was_starved =
            report.termination == Termination::MemoryStarved || stalled >= STARVED_PERCENT;
        if same && was_starved {
            starved.push(stalled);
        } else if let (true, Some(peak)) = (same, report.peak_memory_bytes) {
            peaks.push(peak);
        }
        if peaks.len() + starved.len() == limit {
            break;
        }
    }
    Ok((peaks, starved))
}

pub fn artifacts(db: &Connection, attempt: &str) -> Result<Vec<ArtifactInfo>, DevqError> {
    let mut statement = db
        .prepare("SELECT id, name, size, sha256 FROM artifacts WHERE attempt_id = ?1 ORDER BY name")
        .map_err(internal)?;
    let rows = statement
        .query_map([attempt], |r| {
            Ok(ArtifactInfo {
                id: r.get(0)?,
                name: r.get(1)?,
                size: u64::try_from(r.get::<_, i64>(2)?).unwrap_or(0),
                sha256: r.get(3)?,
            })
        })
        .map_err(internal)?;
    rows.collect::<Result<_, _>>().map_err(internal)
}
