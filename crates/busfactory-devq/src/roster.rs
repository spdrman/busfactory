use busfactory_devq_core::DevqError;
use rusqlite::{params, Connection};
use serde::Serialize;

use crate::audit;
use crate::store::{int, internal};

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Standing {
    In,
    Out,
    Maintenance,
}

impl Standing {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::In => "in",
            Self::Out => "out",
            Self::Maintenance => "maintenance",
        }
    }

    fn audit_kind(self) -> &'static str {
        match self {
            Self::In => "node_add",
            Self::Out => "node_remove",
            Self::Maintenance => "node_maintain",
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct Member {
    pub hostname: String,
    pub standing: Standing,
    pub why: String,
    pub actor: String,
    pub at_ms: u64,
}

pub fn all(db: &Connection) -> Result<Vec<Member>, DevqError> {
    let mut statement = db
        .prepare("SELECT hostname, standing, why, actor, at_ms FROM roster ORDER BY hostname")
        .map_err(internal)?;
    let rows = statement
        .query_map([], |r| {
            Ok(Member {
                hostname: r.get(0)?,
                standing: match r.get::<_, String>(1)?.as_str() {
                    "out" => Standing::Out,
                    "maintenance" => Standing::Maintenance,
                    _ => Standing::In,
                },
                why: r.get(2)?,
                actor: r.get(3)?,
                at_ms: u64::try_from(r.get::<_, i64>(4)?).unwrap_or(0),
            })
        })
        .map_err(internal)?;
    rows.collect::<Result<_, _>>().map_err(internal)
}

fn upsert(db: &Connection, now_ms: u64, hostname: &str, standing: Standing, why: &str, actor: &str) -> Result<(), DevqError> {
    db.execute(
        "INSERT INTO roster (hostname, standing, why, actor, at_ms) VALUES (?1, ?2, ?3, ?4, ?5)
         ON CONFLICT(hostname) DO UPDATE SET standing = excluded.standing, why = excluded.why,
             actor = excluded.actor, at_ms = excluded.at_ms",
        params![hostname, standing.as_str(), why, actor, int(now_ms)],
    )
    .map(drop)
    .map_err(internal)
}

pub fn seed(db: &Connection, now_ms: u64, expected: &[String], removed: &[String]) -> Result<bool, DevqError> {
    let empty: bool = db
        .query_row("SELECT NOT EXISTS (SELECT 1 FROM roster)", [], |r| r.get(0))
        .map_err(internal)?;
    if !empty {
        return Ok(false);
    }
    for name in expected {
        upsert(db, now_ms, name, Standing::In, "seeded from pool.expected_workers", "coordinator")?;
    }
    for name in removed {
        upsert(db, now_ms, name, Standing::Out, "taken out before the roster existed", "coordinator")?;
    }
    Ok(!expected.is_empty() || !removed.is_empty())
}

pub fn set(
    db: &Connection,
    now_ms: u64,
    hostname: &str,
    standing: Standing,
    why: &str,
    actor: &str,
) -> Result<(), DevqError> {
    upsert(db, now_ms, hostname, standing, why, actor)?;
    audit::record(
        db,
        now_ms,
        actor,
        standing.audit_kind(),
        hostname,
        serde_json::json!({ "standing": standing.as_str(), "why": why }),
    )
}

pub fn config_differences(members: &[Member], expected: &[String]) -> Vec<String> {
    let mut found = Vec::new();
    for name in expected {
        match members.iter().find(|m| m.hostname.eq_ignore_ascii_case(name)) {
            Some(m) if m.standing == Standing::In => {}
            Some(m) => found.push(format!(
                "pool.expected_workers lists {name} but the roster has it {} ({}); the roster wins, change it with node add",
                m.standing.as_str(),
                m.why
            )),
            None => found.push(format!(
                "pool.expected_workers lists {name} but the roster does not know it; the roster wins, add it with node add {name}"
            )),
        }
    }
    for m in members.iter().filter(|m| m.standing == Standing::In) {
        if !expected.iter().any(|name| name.eq_ignore_ascii_case(&m.hostname)) {
            found.push(format!(
                "the roster has {} in but pool.expected_workers does not list it; the roster wins",
                m.hostname
            ));
        }
    }
    found
}
