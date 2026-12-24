use busfactory_devq_core::config::Role;
use busfactory_devq_core::DevqError;
use rusqlite::{params, Connection};
use serde::{Deserialize, Serialize};

use crate::audit;
use crate::roster::{self, RoleChange, Standing};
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
            holder TEXT NOT NULL,
            standing TEXT,
            standing_kept INTEGER NOT NULL DEFAULT 1,
            ended INTEGER NOT NULL DEFAULT 0,
            label_pending TEXT
        )",
    )
    .map_err(internal)
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Held {
    pub role: Option<Role>,
    pub standing: Option<Standing>,
    pub standing_kept: bool,
}

pub fn held(db: &Connection, hostname: &str) -> Result<Option<Held>, DevqError> {
    let row = db.query_row(
        "SELECT previous, standing, standing_kept FROM role_lease WHERE hostname = ?1 AND ended = 0",
        [hostname],
        |r| Ok((r.get::<_, Option<String>>(0)?, r.get::<_, Option<String>>(1)?, r.get::<_, bool>(2)?)),
    );
    match row {
        Ok((role, standing, standing_kept)) => Ok(Some(Held {
            role: role.and_then(|t| serde_json::from_str(&t).ok()),
            standing: standing.and_then(|t| serde_json::from_str(&t).ok()),
            standing_kept,
        })),
        Err(rusqlite::Error::QueryReturnedNoRows) => Ok(None),
        Err(e) => Err(internal(e)),
    }
}

pub fn grant(
    db: &Connection,
    now_ms: u64,
    hostname: &str,
    change: &RoleLeaseChange,
    held: Held,
    holder: &str,
) -> Result<(), DevqError> {
    let expires_ms = now_ms.saturating_add(change.for_seconds.saturating_mul(1000));
    db.execute("DELETE FROM role_lease WHERE hostname = ?1", [hostname])
        .map_err(internal)?;
    db.execute(
        "INSERT INTO role_lease (hostname, previous, expires_ms, holder, standing, standing_kept) VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
        params![
            hostname,
            held.role.and_then(|r| serde_json::to_string(&r).ok()),
            int(expires_ms),
            holder,
            held.standing.and_then(|s| serde_json::to_string(&s).ok()),
            held.standing_kept
        ],
    )
    .map_err(internal)?;
    audit::record(
        db,
        now_ms,
        holder,
        "role_lease",
        hostname,
        serde_json::json!({ "role": change.role, "why": change.why, "until_ms": expires_ms, "reverts_to": held.role, "standing_before": held.standing }),
    )
}

pub fn release(db: &Connection, hostname: &str) -> Result<(), DevqError> {
    db.execute("DELETE FROM role_lease WHERE hostname = ?1", [hostname])
        .map(drop)
        .map_err(internal)
}

pub fn node_changed_by_hand(db: &Connection, hostname: &str) -> Result<(), DevqError> {
    db.execute(
        "DELETE FROM role_lease WHERE hostname = ?1 AND ended = 1",
        [hostname],
    )
    .map_err(internal)?;
    db.execute(
        "UPDATE role_lease SET standing_kept = 0 WHERE hostname = ?1",
        [hostname],
    )
    .map(drop)
    .map_err(internal)
}

pub fn pending_labels(db: &Connection) -> Result<Vec<(String, String)>, DevqError> {
    db.prepare("SELECT hostname, label_pending FROM role_lease WHERE ended = 1 AND label_pending IS NOT NULL ORDER BY hostname")
        .map_err(internal)?
        .query_map([], |r| Ok((r.get(0)?, r.get(1)?)))
        .map_err(internal)?
        .collect::<Result<_, _>>()
        .map_err(internal)
}

pub fn lapse(db: &Connection, now_ms: u64) -> Result<Vec<(String, Option<Role>)>, DevqError> {
    let due: Vec<String> = db
        .prepare("SELECT hostname FROM role_lease WHERE ended = 0 AND expires_ms <= ?1 ORDER BY hostname")
        .map_err(internal)?
        .query_map([int(now_ms)], |r| r.get(0))
        .map_err(internal)?
        .collect::<Result<_, _>>()
        .map_err(internal)?;
    let mut ended = Vec::new();
    for hostname in due {
        let Some(held) = held(db, &hostname)? else {
            continue;
        };
        match held.role {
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
        let now_standing = roster::all(db)?
            .into_iter()
            .find(|m| m.hostname.eq_ignore_ascii_case(&hostname))
            .map(|m| m.standing);
        let restored = match held.standing {
            Some(before) if held.standing_kept && now_standing != Some(before) => Some(before),
            _ => None,
        };
        if let Some(before) = restored {
            roster::set(
                db,
                now_ms,
                &hostname,
                before,
                "the role lease ended",
                "role-lease",
            )?;
        }
        let label = match restored {
            Some(Standing::In) => Some("restore"),
            Some(_) => Some("drop"),
            None if held.role == Some(Role::Control) => Some("drop"),
            None => None,
        };
        audit::record(
            db,
            now_ms,
            "role-lease",
            "role_lease_end",
            &hostname,
            serde_json::json!({ "reverted_to": held.role, "standing_restored": restored }),
        )?;
        match label {
            Some(label) => {
                db.execute(
                    "UPDATE role_lease SET ended = 1, label_pending = ?2 WHERE hostname = ?1",
                    params![hostname, label],
                )
                .map_err(internal)?;
            }
            None => release(db, &hostname)?,
        }
        ended.push((hostname, held.role));
    }
    Ok(ended)
}
