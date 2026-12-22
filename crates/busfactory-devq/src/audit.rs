use busfactory_devq_core::DevqError;
use rusqlite::{params, Connection};
use serde::Serialize;

use crate::store::{int, internal};

#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct Entry {
    pub at_ms: u64,
    pub actor: String,
    pub kind: String,
    pub subject: String,
    pub detail: serde_json::Value,
}

pub fn record(
    db: &Connection,
    at_ms: u64,
    actor: &str,
    kind: &str,
    subject: &str,
    detail: serde_json::Value,
) -> Result<(), DevqError> {
    db.execute(
        "INSERT INTO audit (at_ms, actor, kind, subject, detail) VALUES (?1, ?2, ?3, ?4, ?5)",
        params![int(at_ms), actor, kind, subject, detail.to_string()],
    )
    .map(drop)
    .map_err(internal)
}

fn entry(r: &rusqlite::Row<'_>) -> rusqlite::Result<Entry> {
    Ok(Entry {
        at_ms: u64::try_from(r.get::<_, i64>(0)?).unwrap_or(0),
        actor: r.get(1)?,
        kind: r.get(2)?,
        subject: r.get(3)?,
        detail: serde_json::from_str(&r.get::<_, String>(4)?).unwrap_or(serde_json::Value::Null),
    })
}

pub fn since(db: &Connection, from_ms: u64) -> Result<Vec<Entry>, DevqError> {
    let mut statement = db
        .prepare(
            "SELECT at_ms, actor, kind, subject, detail FROM audit WHERE at_ms >= ?1 ORDER BY at_ms, id",
        )
        .map_err(internal)?;
    let rows = statement
        .query_map([int(from_ms)], entry)
        .map_err(internal)?;
    rows.collect::<Result<_, _>>().map_err(internal)
}

fn meta(db: &Connection, key: &str) -> Option<String> {
    db.query_row("SELECT value FROM meta WHERE key = ?1", [key], |r| r.get(0))
        .ok()
}

fn set_meta(db: &Connection, key: &str, value: &str) -> Result<(), DevqError> {
    db.execute(
        "INSERT INTO meta (key, value) VALUES (?1, ?2)
         ON CONFLICT(key) DO UPDATE SET value = excluded.value",
        [key, value],
    )
    .map(drop)
    .map_err(internal)
}

pub fn record_start(
    db: &Connection,
    now_ms: u64,
    version: &str,
    config_hash: &str,
    pool: &str,
    host: &str,
) -> Result<Entry, DevqError> {
    let started_before: bool = db
        .query_row("SELECT EXISTS (SELECT 1 FROM audit WHERE kind = 'start')", [], |r| r.get(0))
        .map_err(internal)?;
    let previous_stop = match meta(db, "clean_stop").as_deref() {
        Some("1") => "clean",
        _ if started_before => "unclean",
        _ => "none",
    };
    let started = Entry {
        at_ms: now_ms,
        actor: "coordinator".into(),
        kind: "start".into(),
        subject: pool.into(),
        detail: serde_json::json!({
            "version": version,
            "config_hash": config_hash,
            "pool": pool,
            "host": host,
            "previous_stop": previous_stop,
            "last_heartbeat_ms": meta(db, "heartbeat_ms").and_then(|v| v.parse::<u64>().ok()),
        }),
    };
    set_meta(db, "clean_stop", "0")?;
    record(db, now_ms, &started.actor, &started.kind, &started.subject, started.detail.clone())?;
    Ok(started)
}

pub fn record_stop(db: &Connection, now_ms: u64, signal: &str) -> Result<(), DevqError> {
    record(db, now_ms, "coordinator", "stop", "coordinator", serde_json::json!({ "signal": signal }))?;
    set_meta(db, "clean_stop", "1")
}

pub fn last_start_warning(db: &Connection) -> Result<Option<String>, DevqError> {
    let last = db
        .query_row(
            "SELECT at_ms, actor, kind, subject, detail FROM audit WHERE kind = 'start' ORDER BY at_ms DESC, id DESC LIMIT 1",
            [],
            entry,
        )
        .map(Some)
        .or_else(|e| match e {
            rusqlite::Error::QueryReturnedNoRows => Ok(None),
            other => Err(other),
        })
        .map_err(internal)?;
    Ok(last
        .filter(|start| start.detail["previous_stop"] == "unclean")
        .map(|start| {
            format!(
                "the coordinator started at {} with no known cause: the run before it never recorded a stop (killed, crashed or restarted from outside); see busfactory --devq audit",
                utc(start.at_ms)
            )
        }))
}

pub fn utc(ms: u64) -> String {
    let secs = i64::try_from(ms / 1000).unwrap_or(0);
    let (days, rest) = (secs.div_euclid(86_400), secs.rem_euclid(86_400));
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z.rem_euclid(146_097);
    let yoe = (doe - doe / 1_460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let day = doy - (153 * mp + 2) / 5 + 1;
    let month = if mp < 10 { mp + 3 } else { mp - 9 };
    let year = yoe + era * 400 + i64::from(month <= 2);
    format!(
        "{year:04}-{month:02}-{day:02}T{:02}:{:02}:{:02}Z",
        rest / 3_600,
        rest % 3_600 / 60,
        rest % 60
    )
}

pub fn current_actor() -> String {
    std::env::var("USER")
        .or_else(|_| std::env::var("LOGNAME"))
        .unwrap_or_else(|_| "unknown".into())
}
