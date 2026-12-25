use busfactory_depot_core::DepotError;
use rusqlite::{params, Connection};
use serde::{Deserialize, Serialize};

use busfactory_depot_core::config::Role;

use crate::audit;
use crate::store::{int, internal};

#[derive(Clone, Copy, Debug, PartialEq, Eq, Deserialize, Serialize)]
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
            Self::In => "bus_add",
            Self::Out => "bus_remove",
            Self::Maintenance => "bus_maintain",
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize, Serialize)]
pub struct Member {
    pub hostname: String,
    pub standing: Standing,
    pub why: String,
    pub actor: String,
    pub at_ms: u64,
    pub role: Option<Role>,
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize, Serialize)]
pub struct BusChange {
    pub standing: Standing,
    pub why: String,
    #[serde(default)]
    pub now: bool,
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize, Serialize)]
pub struct RoleChange {
    pub role: Role,
    pub why: String,
}

pub fn all(db: &Connection) -> Result<Vec<Member>, DepotError> {
    let mut statement = db
        .prepare("SELECT hostname, standing, why, actor, at_ms, role FROM roster ORDER BY hostname")
        .map_err(internal)?;
    let rows = statement
        .query_map([], |r| {
            Ok(Member {
                hostname: r.get(0)?,
                standing: match r.get::<_, String>(1)?.as_str() {
                    "in" => Standing::In,
                    "out" => Standing::Out,
                    "maintenance" => Standing::Maintenance,
                    other => {
                        tracing::warn!(
                            standing = other,
                            "unknown bus standing in the roster, reading it as maintenance"
                        );
                        Standing::Maintenance
                    }
                },
                why: r.get(2)?,
                actor: r.get(3)?,
                at_ms: u64::try_from(r.get::<_, i64>(4)?).unwrap_or(0),
                role: match r.get::<_, Option<String>>(5)?.as_deref() {
                    Some("control") => Some(Role::Control),
                    Some("bus") => Some(Role::Bus),
                    _ => None,
                },
            })
        })
        .map_err(internal)?;
    rows.collect::<Result<_, _>>().map_err(internal)
}

fn upsert(
    db: &Connection,
    now_ms: u64,
    hostname: &str,
    standing: Standing,
    why: &str,
    actor: &str,
) -> Result<(), DepotError> {
    db.execute(
        "INSERT INTO roster (hostname, standing, why, actor, at_ms) VALUES (?1, ?2, ?3, ?4, ?5)
         ON CONFLICT(hostname) DO UPDATE SET standing = excluded.standing, why = excluded.why,
             actor = excluded.actor, at_ms = excluded.at_ms",
        params![hostname, standing.as_str(), why, actor, int(now_ms)],
    )
    .map(drop)
    .map_err(internal)
}

pub fn seed(
    db: &Connection,
    now_ms: u64,
    expected: &[String],
    removed: &[String],
) -> Result<bool, DepotError> {
    let empty: bool = db
        .query_row("SELECT NOT EXISTS (SELECT 1 FROM roster)", [], |r| r.get(0))
        .map_err(internal)?;
    if !empty {
        return Ok(false);
    }
    for name in expected {
        upsert(
            db,
            now_ms,
            name,
            Standing::In,
            "seeded from fleet.expected_buses",
            "coordinator",
        )?;
    }
    for name in removed {
        upsert(
            db,
            now_ms,
            name,
            Standing::Out,
            "taken out before the roster existed",
            "coordinator",
        )?;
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
) -> Result<(), DepotError> {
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

pub fn set_role(
    db: &Connection,
    now_ms: u64,
    hostname: &str,
    change: &RoleChange,
    actor: &str,
) -> Result<(), DepotError> {
    let role = match change.role {
        Role::Control => "control",
        Role::Bus => "bus",
    };
    let own = if db.is_autocommit() {
        Some(db.unchecked_transaction().map_err(internal)?)
    } else {
        None
    };
    let was_in = db
        .query_row(
            "SELECT standing = 'in' FROM roster WHERE hostname = ?1",
            [hostname],
            |r| r.get::<_, bool>(0),
        )
        .unwrap_or(false);
    db.execute(
        "INSERT INTO roster (hostname, standing, why, actor, at_ms, role) VALUES (?1, 'out', ?2, ?3, ?4, ?5)
         ON CONFLICT(hostname) DO UPDATE SET role = excluded.role",
        params![hostname, change.why, actor, int(now_ms), role],
    )
    .map_err(internal)?;
    audit::record(
        db,
        now_ms,
        actor,
        "bus_role",
        hostname,
        serde_json::json!({ "role": role, "why": change.why }),
    )?;
    if change.role == Role::Control && was_in {
        set(
            db,
            now_ms,
            hostname,
            Standing::Out,
            &format!("became a control bus: {}", change.why),
            actor,
        )?;
    }
    own.map_or(Ok(()), |tx| tx.commit().map_err(internal))
}

pub enum Difference<'a> {
    Unknown(&'a str),
    NotIn(&'a str, &'a Member),
    Unlisted(&'a Member),
}

impl std::fmt::Display for Difference<'_> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Unknown(name) => write!(
                f,
                "fleet.expected_buses lists {name} but the roster does not know it; the roster wins, add it with bus check-in {name}"
            ),
            Self::NotIn(name, m) => write!(
                f,
                "fleet.expected_buses lists {name} but the roster has it {} ({}); the roster wins, change it with bus check-in",
                m.standing.as_str(),
                m.why
            ),
            Self::Unlisted(m) => write!(
                f,
                "the roster has {} in but fleet.expected_buses does not list it; the roster wins",
                m.hostname
            ),
        }
    }
}

pub fn config_differences<'a>(
    members: &'a [Member],
    expected: &'a [String],
) -> Vec<Difference<'a>> {
    let mut found = Vec::new();
    for name in expected {
        match members
            .iter()
            .find(|m| m.hostname.eq_ignore_ascii_case(name))
        {
            Some(m) if m.standing == Standing::In => {}
            Some(m) => found.push(Difference::NotIn(name, m)),
            None => found.push(Difference::Unknown(name)),
        }
    }
    for m in members.iter().filter(|m| m.standing == Standing::In) {
        if !expected
            .iter()
            .any(|name| name.eq_ignore_ascii_case(&m.hostname))
        {
            found.push(Difference::Unlisted(m));
        }
    }
    found
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::store;

    fn journal() -> (tempfile::TempDir, Connection) {
        let dir = tempfile::tempdir().unwrap();
        let db = store::open(&dir.path().join("journal.sqlite"), "p").unwrap();
        (dir, db)
    }

    fn names(members: &[Member], standing: Standing) -> Vec<String> {
        members
            .iter()
            .filter(|m| m.standing == standing)
            .map(|m| m.hostname.clone())
            .collect()
    }

    fn strings(items: &[&str]) -> Vec<String> {
        items.iter().map(|s| (*s).to_owned()).collect()
    }

    #[test]
    fn a_standing_this_version_does_not_know_reads_as_maintenance() {
        let (_dir, db) = journal();
        db.execute(
            "INSERT INTO roster (hostname, standing, why, actor, at_ms) VALUES ('MARS', 'paused', 'x', 'rom', 1)",
            [],
        )
        .unwrap();
        let members = all(&db).unwrap();
        assert_eq!(members[0].standing, Standing::Maintenance);
    }

    #[test]
    fn an_empty_roster_is_seeded_once_from_the_config_list() {
        let (_dir, db) = journal();
        assert!(seed(&db, 1_000, &strings(&["HIGARA", "MARS"]), &[]).unwrap());
        let members = all(&db).unwrap();
        assert_eq!(names(&members, Standing::In), ["HIGARA", "MARS"]);
        assert_eq!(members[0].at_ms, 1_000);
        assert!(!seed(&db, 2_000, &strings(&["NAS"]), &[]).unwrap());
        assert_eq!(names(&all(&db).unwrap(), Standing::In), ["HIGARA", "MARS"]);
    }

    #[test]
    fn buses_taken_out_before_the_roster_existed_are_seeded_as_out() {
        let (_dir, db) = journal();
        seed(&db, 1_000, &strings(&["MARS"]), &strings(&["HIGARA"])).unwrap();
        let members = all(&db).unwrap();
        assert_eq!(names(&members, Standing::Out), ["HIGARA"]);
        assert_eq!(names(&members, Standing::In), ["MARS"]);
    }

    #[test]
    fn a_change_keeps_who_when_and_why_and_writes_an_audit_entry_of_the_matching_kind() {
        let (_dir, db) = journal();
        seed(&db, 1_000, &strings(&["HIGARA", "MARS"]), &[]).unwrap();
        set(
            &db,
            5_000,
            "higara",
            Standing::Maintenance,
            "disk swap",
            "rom",
        )
        .unwrap();
        set(&db, 6_000, "MARS", Standing::Out, "retired", "rom").unwrap();
        set(&db, 7_000, "HIGARA", Standing::In, "back", "rom").unwrap();
        let members = all(&db).unwrap();
        assert_eq!(members.len(), 2);
        let higara = members
            .iter()
            .find(|m| m.hostname.eq_ignore_ascii_case("HIGARA"))
            .unwrap();
        assert_eq!(
            (
                higara.standing,
                higara.why.as_str(),
                higara.actor.as_str(),
                higara.at_ms
            ),
            (Standing::In, "back", "rom", 7_000)
        );
        let trail: Vec<(String, String, String)> = audit::since(&db, 0)
            .unwrap()
            .into_iter()
            .map(|e| (e.kind, e.subject, e.actor))
            .collect();
        assert_eq!(
            trail,
            [
                (
                    "bus_maintain".to_owned(),
                    "higara".to_owned(),
                    "rom".to_owned()
                ),
                ("bus_remove".to_owned(), "MARS".to_owned(), "rom".to_owned()),
                ("bus_add".to_owned(), "HIGARA".to_owned(), "rom".to_owned()),
            ]
        );
        let first = &audit::since(&db, 0).unwrap()[0];
        assert_eq!(first.detail["why"], "disk swap");
    }

    #[test]
    fn the_config_list_after_the_first_start_is_only_reported_when_it_differs() {
        let (_dir, db) = journal();
        seed(&db, 1_000, &strings(&["HIGARA", "MARS"]), &[]).unwrap();
        set(&db, 2_000, "HIGARA", Standing::Out, "gone", "rom").unwrap();
        let members = all(&db).unwrap();
        assert!(config_differences(&members, &strings(&["MARS"])).is_empty());
        let expected = strings(&["HIGARA", "MARS"]);
        let differences: Vec<String> = config_differences(&members, &expected)
            .iter()
            .map(ToString::to_string)
            .collect();
        assert_eq!(differences.len(), 1);
        assert!(
            differences[0].contains("HIGARA") && differences[0].contains("out"),
            "{differences:?}"
        );
        let more = strings(&["MARS", "NAS"]);
        let added: Vec<String> = config_differences(&members, &more)
            .iter()
            .map(ToString::to_string)
            .collect();
        assert_eq!(added.len(), 1);
        assert!(added[0].contains("NAS"), "{added:?}");
    }

    #[test]
    fn a_role_change_that_cannot_be_audited_leaves_the_roster_as_it_was() {
        let (_dir, db) = journal();
        seed(&db, 1_000, &strings(&["HIGARA"]), &[]).unwrap();
        db.execute("DROP TABLE audit", []).unwrap();
        let change = RoleChange {
            role: Role::Control,
            why: "registry".into(),
        };
        assert!(set_role(&db, 2_000, "HIGARA", &change, "rom").is_err());
        let members = all(&db).unwrap();
        assert_eq!((members[0].role, members[0].standing), (None, Standing::In));
    }
}
