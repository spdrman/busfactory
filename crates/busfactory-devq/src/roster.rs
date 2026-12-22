use busfactory_devq_core::DevqError;
use rusqlite::Connection;
use serde::Serialize;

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
    let _ = db;
    unimplemented!()
}

pub fn seed(db: &Connection, now_ms: u64, expected: &[String], removed: &[String]) -> Result<bool, DevqError> {
    let _ = (db, now_ms, expected, removed);
    unimplemented!()
}

pub fn set(
    db: &Connection,
    now_ms: u64,
    hostname: &str,
    standing: Standing,
    why: &str,
    actor: &str,
) -> Result<(), DevqError> {
    let _ = (db, now_ms, hostname, standing, why, actor);
    unimplemented!()
}

pub fn config_differences(members: &[Member], expected: &[String]) -> Vec<String> {
    let _ = (members, expected);
    unimplemented!()
}
