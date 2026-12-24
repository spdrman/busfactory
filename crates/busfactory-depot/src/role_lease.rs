use busfactory_depot_core::config::Role;
use busfactory_depot_core::DepotError;
use rusqlite::{params, Connection, OptionalExtension};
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

pub fn ensure(db: &Connection) -> Result<(), DepotError> {
    db.execute_batch(
        "CREATE TABLE IF NOT EXISTS role_lease (
            hostname TEXT PRIMARY KEY COLLATE NOCASE,
            previous TEXT,
            expires_ms INTEGER NOT NULL,
            holder TEXT NOT NULL,
            standing TEXT,
            standing_kept INTEGER NOT NULL DEFAULT 1,
            ended INTEGER NOT NULL DEFAULT 0,
            label_pending TEXT,
            length_ms INTEGER NOT NULL,
            role_from_file INTEGER NOT NULL DEFAULT 0
        )",
    )
    .map_err(internal)
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Held {
    pub role: Option<Role>,
    pub role_from_file: bool,
    pub standing: Option<Standing>,
    pub standing_kept: bool,
}

pub fn held(db: &Connection, hostname: &str) -> Result<Option<Held>, DepotError> {
    let row = db.query_row(
        "SELECT previous, standing, standing_kept, role_from_file FROM role_lease WHERE hostname = ?1 AND ended = 0",
        [hostname],
        |r| Ok((r.get::<_, Option<String>>(0)?, r.get::<_, Option<String>>(1)?, r.get::<_, bool>(2)?, r.get::<_, bool>(3)?)),
    );
    match row {
        Ok((role, standing, standing_kept, role_from_file)) => Ok(Some(Held {
            role: role.and_then(|t| serde_json::from_str(&t).ok()),
            role_from_file,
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
) -> Result<(), DepotError> {
    let length_ms = change.for_seconds.saturating_mul(1000);
    let expires_ms = now_ms.saturating_add(length_ms);
    let label_owed: Option<String> = db
        .query_row(
            "SELECT label_pending FROM role_lease WHERE hostname = ?1",
            [hostname],
            |r| r.get(0),
        )
        .optional()
        .map_err(internal)?
        .flatten()
        .filter(|_| change.role == Role::Worker);
    db.execute("DELETE FROM role_lease WHERE hostname = ?1", [hostname])
        .map_err(internal)?;
    db.execute(
        "INSERT INTO role_lease (hostname, previous, expires_ms, holder, standing, standing_kept, label_pending, length_ms, role_from_file)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9)",
        params![
            hostname,
            held.role.and_then(|r| serde_json::to_string(&r).ok()),
            int(expires_ms),
            holder,
            held.standing.and_then(|s| serde_json::to_string(&s).ok()),
            held.standing_kept,
            label_owed,
            int(length_ms),
            held.role_from_file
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

pub fn release(db: &Connection, hostname: &str, role: Role) -> Result<(), DepotError> {
    db.execute(
        "DELETE FROM role_lease WHERE hostname = ?1 AND (?2 OR label_pending IS NULL)",
        params![hostname, role == Role::Control],
    )
    .map_err(internal)?;
    db.execute(
        "UPDATE role_lease SET ended = 1 WHERE hostname = ?1",
        [hostname],
    )
    .map(drop)
    .map_err(internal)
}

pub fn label_set(db: &Connection, hostname: &str) -> Result<(), DepotError> {
    db.execute(
        "DELETE FROM role_lease WHERE hostname = ?1 AND ended = 1",
        [hostname],
    )
    .map_err(internal)?;
    db.execute(
        "UPDATE role_lease SET label_pending = NULL WHERE hostname = ?1",
        [hostname],
    )
    .map(drop)
    .map_err(internal)
}

pub fn node_changed_by_hand(db: &Connection, hostname: &str) -> Result<(), DepotError> {
    db.execute(
        "DELETE FROM role_lease WHERE hostname = ?1 AND ended = 1",
        [hostname],
    )
    .map_err(internal)?;
    db.execute(
        "UPDATE role_lease SET standing_kept = 0, label_pending = NULL WHERE hostname = ?1",
        [hostname],
    )
    .map(drop)
    .map_err(internal)
}

pub fn pending_labels(db: &Connection) -> Result<Vec<(String, String)>, DepotError> {
    db.prepare("SELECT hostname, label_pending FROM role_lease WHERE label_pending IS NOT NULL ORDER BY hostname")
        .map_err(internal)?
        .query_map([], |r| Ok((r.get(0)?, r.get(1)?)))
        .map_err(internal)?
        .collect::<Result<_, _>>()
        .map_err(internal)
}

pub fn lapse(db: &Connection, now_ms: u64) -> Result<Vec<(String, Option<Role>)>, DepotError> {
    let due: Vec<(String, bool)> = db
        .prepare(
            "SELECT hostname, expires_ms <= ?1 FROM role_lease
             WHERE ended = 0 AND (expires_ms <= ?1 OR expires_ms > ?1 + length_ms) ORDER BY hostname",
        )
        .map_err(internal)?
        .query_map([int(now_ms)], |r| Ok((r.get(0)?, r.get(1)?)))
        .map_err(internal)?
        .collect::<Result<_, _>>()
        .map_err(internal)?;
    let mut ended = Vec::new();
    for (hostname, over) in due {
        if !over {
            db.execute(
                "UPDATE role_lease SET expires_ms = ?2 + length_ms WHERE hostname = ?1",
                params![hostname, int(now_ms)],
            )
            .map_err(internal)?;
            continue;
        }
        match end(db, now_ms, &hostname) {
            Ok(role) => ended.push((hostname, role)),
            Err(e) => {
                tracing::warn!(error = %e, node = %hostname, "could not end a role lease, trying again on the next pass");
            }
        }
    }
    Ok(ended)
}

fn end(db: &Connection, now_ms: u64, hostname: &str) -> Result<Option<Role>, DepotError> {
    let tx = db.unchecked_transaction().map_err(internal)?;
    let Some(held) = held(&tx, hostname)? else {
        return Ok(None);
    };
    match held.role.filter(|_| !held.role_from_file) {
        Some(role) => roster::set_role(
            db,
            now_ms,
            hostname,
            &RoleChange {
                role,
                why: "the role lease ended".into(),
            },
            "role-lease",
        )?,
        None => {
            db.execute(
                "UPDATE roster SET role = NULL WHERE hostname = ?1",
                [hostname],
            )
            .map_err(internal)?;
        }
    }
    let now_standing = roster::all(db)?
        .into_iter()
        .find(|m| m.hostname.eq_ignore_ascii_case(hostname))
        .map(|m| m.standing);
    let restored = held
        .standing
        .filter(|before| held.standing_kept && now_standing != Some(*before));
    if let Some(before) = restored {
        roster::set(
            db,
            now_ms,
            hostname,
            before,
            "the role lease ended",
            "role-lease",
        )?;
    }
    let label = match (held.role, restored) {
        (Some(Role::Control), _) => Some("drop"),
        (_, Some(Standing::In)) => Some("restore"),
        (_, Some(_)) => Some("drop"),
        (_, None) => None,
    };
    audit::record(
        db,
        now_ms,
        "role-lease",
        "role_lease_end",
        hostname,
        serde_json::json!({ "reverted_to": held.role, "standing_restored": restored }),
    )?;
    db.execute(
        "UPDATE role_lease SET ended = 1, label_pending = COALESCE(?2, label_pending) WHERE hostname = ?1",
        params![hostname, label],
    )
    .map_err(internal)?;
    db.execute(
        "DELETE FROM role_lease WHERE hostname = ?1 AND label_pending IS NULL",
        [hostname],
    )
    .map_err(internal)?;
    tx.commit().map_err(internal)?;
    Ok(held.role)
}
