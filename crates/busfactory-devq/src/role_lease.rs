use busfactory_devq_core::config::Role;
use busfactory_devq_core::DevqError;
use rusqlite::{params, Connection};
use serde::{Deserialize, Serialize};

use crate::audit;
use crate::roster::{self, RoleChange};
use crate::store::{int, internal};

pub const MAX_LEASE_SECONDS: u64 = 24 * 3600;

#[derive(Clone, Debug, PartialEq, Eq, Deserialize, Serialize)]
pub struct RoleLeaseChange {
    pub role: Role,
    pub why: String,
    pub for_seconds: u64,
}

pub fn ensure(db: &Connection) -> Result<(), DevqError> {
    db.execute_batch(
        "CREATE TABLE IF NOT EXISTS role_lease (
            hostname TEXT PRIMARY KEY COLLATE NOCASE,
            previous TEXT,
            expires_ms INTEGER NOT NULL,
            holder TEXT NOT NULL
        )",
    )
    .map_err(internal)
}

pub fn previous(db: &Connection, hostname: &str) -> Result<Option<Option<Role>>, DevqError> {
    let held = db.query_row(
        "SELECT previous FROM role_lease WHERE hostname = ?1",
        [hostname],
        |r| r.get::<_, Option<String>>(0),
    );
    match held {
        Ok(text) => Ok(Some(text.and_then(|t| serde_json::from_str(&t).ok()))),
        Err(rusqlite::Error::QueryReturnedNoRows) => Ok(None),
        Err(e) => Err(internal(e)),
    }
}

pub fn grant(
    db: &Connection,
    now_ms: u64,
    hostname: &str,
    change: &RoleLeaseChange,
    previous: Option<Role>,
    holder: &str,
) -> Result<(), DevqError> {
    let expires_ms = now_ms.saturating_add(change.for_seconds.saturating_mul(1000));
    db.execute(
        "INSERT INTO role_lease (hostname, previous, expires_ms, holder) VALUES (?1, ?2, ?3, ?4)
         ON CONFLICT(hostname) DO UPDATE SET previous = excluded.previous, expires_ms = excluded.expires_ms, holder = excluded.holder",
        params![hostname, previous.and_then(|r| serde_json::to_string(&r).ok()), int(expires_ms), holder],
    )
    .map_err(internal)?;
    audit::record(
        db,
        now_ms,
        holder,
        "role_lease",
        hostname,
        serde_json::json!({ "role": change.role, "why": change.why, "until_ms": expires_ms, "reverts_to": previous }),
    )
}

pub fn release(db: &Connection, hostname: &str) -> Result<(), DevqError> {
    db.execute("DELETE FROM role_lease WHERE hostname = ?1", [hostname])
        .map(drop)
        .map_err(internal)
}

pub fn lapse(db: &Connection, now_ms: u64) -> Result<Vec<(String, Option<Role>)>, DevqError> {
    let due: Vec<(String, Option<String>)> = db
        .prepare(
            "SELECT hostname, previous FROM role_lease WHERE expires_ms <= ?1 ORDER BY hostname",
        )
        .map_err(internal)?
        .query_map([int(now_ms)], |r| Ok((r.get(0)?, r.get(1)?)))
        .map_err(internal)?
        .collect::<Result<_, _>>()
        .map_err(internal)?;
    let mut ended = Vec::new();
    for (hostname, text) in due {
        let previous: Option<Role> = text.and_then(|t| serde_json::from_str(&t).ok());
        match previous {
            Some(role) => roster::set_role(
                db,
                now_ms,
                &hostname,
                &RoleChange {
                    role,
                    why: "the role lease ended".into(),
                },
                "role-lease",
            )?,
            None => {
                db.execute(
                    "UPDATE roster SET role = NULL WHERE hostname = ?1",
                    [&hostname],
                )
                .map_err(internal)?;
            }
        }
        audit::record(
            db,
            now_ms,
            "role-lease",
            "role_lease_end",
            &hostname,
            serde_json::json!({ "reverted_to": previous }),
        )?;
        release(db, &hostname)?;
        ended.push((hostname, previous));
    }
    Ok(ended)
}
