use busfactory_devq_core::DevqError;
use rusqlite::Connection;
use serde::Serialize;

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
    let _ = (db, at_ms, actor, kind, subject, detail);
    unimplemented!()
}

pub fn since(db: &Connection, from_ms: u64) -> Result<Vec<Entry>, DevqError> {
    let _ = (db, from_ms);
    unimplemented!()
}

pub fn record_start(
    db: &Connection,
    now_ms: u64,
    version: &str,
    config_hash: &str,
    pool: &str,
    host: &str,
) -> Result<Entry, DevqError> {
    let _ = (db, now_ms, version, config_hash, pool, host);
    unimplemented!()
}

pub fn record_stop(db: &Connection, now_ms: u64, signal: &str) -> Result<(), DevqError> {
    let _ = (db, now_ms, signal);
    unimplemented!()
}

pub fn last_start_warning(db: &Connection) -> Result<Option<String>, DevqError> {
    let _ = db;
    unimplemented!()
}
