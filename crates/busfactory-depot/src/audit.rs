use busfactory_depot_core::DepotError;
use rusqlite::{params, Connection};
use serde::{Deserialize, Serialize};

use crate::store::{int, internal};

#[derive(Clone, Debug, PartialEq, Deserialize, Serialize)]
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
) -> Result<(), DepotError> {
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

pub fn since(db: &Connection, from_ms: u64) -> Result<Vec<Entry>, DepotError> {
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

fn set_meta(db: &Connection, key: &str, value: &str) -> Result<(), DepotError> {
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
    fleet: &str,
) -> Result<Entry, DepotError> {
    let started_before: bool = db
        .query_row(
            "SELECT EXISTS (SELECT 1 FROM audit WHERE kind = 'start')",
            [],
            |r| r.get(0),
        )
        .map_err(internal)?;
    let intent: Option<serde_json::Value> = db
        .query_row(
            "SELECT at_ms, actor, detail FROM audit
             WHERE kind = 'restart_intent' AND id > COALESCE((SELECT MAX(id) FROM audit WHERE kind = 'start'), 0)
             ORDER BY id DESC LIMIT 1",
            [],
            |r| Ok((r.get::<_, i64>(0)?, r.get::<_, String>(1)?, r.get::<_, String>(2)?)),
        )
        .ok()
        .map(|(at_ms, actor, detail)| {
            let detail: serde_json::Value = serde_json::from_str(&detail).unwrap_or_default();
            serde_json::json!({ "at_ms": at_ms, "actor": actor, "reason": detail["reason"] })
        });
    let previous_stop = match meta(db, "clean_stop").as_deref() {
        Some("1") => "clean",
        _ if started_before => "unclean",
        _ => "none",
    };
    let started = Entry {
        at_ms: now_ms,
        actor: "coordinator".into(),
        kind: "start".into(),
        subject: fleet.into(),
        detail: serde_json::json!({
            "version": version,
            "config_hash": config_hash,
            "fleet": fleet,
            "host": serde_json::Value::Null,
            "previous_stop": previous_stop,
            "intent": intent,
            "last_heartbeat_ms": meta(db, "heartbeat_ms").and_then(|v| v.parse::<u64>().ok()),
        }),
    };
    set_meta(db, "clean_stop", "0")?;
    record(
        db,
        now_ms,
        &started.actor,
        &started.kind,
        &started.subject,
        started.detail.clone(),
    )?;
    Ok(started)
}

#[derive(Clone, Debug, PartialEq, Deserialize, Serialize)]
pub struct Posted {
    pub kind: String,
    pub subject: String,
    pub detail: serde_json::Value,
}

pub fn set_start_host(db: &Connection, host: &str) -> Result<(), DepotError> {
    db.execute(
        "UPDATE audit SET detail = json_set(detail, '$.host', ?1)
         WHERE id = (SELECT MAX(id) FROM audit WHERE kind = 'start')",
        [host],
    )
    .map(drop)
    .map_err(internal)
}

pub fn record_intent(
    db: &Connection,
    now_ms: u64,
    actor: &str,
    reason: &str,
) -> Result<(), DepotError> {
    record(
        db,
        now_ms,
        actor,
        "restart_intent",
        "coordinator",
        serde_json::json!({ "reason": reason }),
    )
}

pub fn record_stop(db: &Connection, now_ms: u64, signal: &str) -> Result<(), DepotError> {
    record(
        db,
        now_ms,
        "coordinator",
        "stop",
        "coordinator",
        serde_json::json!({ "signal": signal }),
    )?;
    set_meta(db, "clean_stop", "1")
}

pub fn last_start_warning(db: &Connection) -> Result<Option<String>, DepotError> {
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
    Ok(last.and_then(|start| {
        let at = utc(start.at_ms);
        if start.detail["previous_stop"] == "unclean" {
            Some(format!(
                "the coordinator started at {at} with no known cause: the run before it never recorded a stop (killed, crashed or restarted from outside); see busfactory depot audit"
            ))
        } else if start.detail["previous_stop"] == "clean" && start.detail["intent"].is_null() {
            Some(format!(
                "the coordinator started at {at} with no recorded intent: the run before it stopped cleanly but nobody said why; restart it with a reason, see busfactory depot audit"
            ))
        } else {
            None
        }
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

#[cfg(test)]
mod tests {
    use super::*;
    use crate::store;
    use serde_json::json;

    fn journal() -> (tempfile::TempDir, Connection) {
        let dir = tempfile::tempdir().unwrap();
        let db = store::open(&dir.path().join("journal.sqlite"), "p").unwrap();
        (dir, db)
    }

    fn kinds(entries: &[Entry]) -> Vec<&str> {
        entries.iter().map(|e| e.kind.as_str()).collect()
    }

    #[test]
    fn an_audit_entry_keeps_who_what_which_and_its_detail() {
        let (_dir, db) = journal();
        record(
            &db,
            5_000,
            "rom",
            "bus_remove",
            "HIGARA",
            json!({"label_removed": true}),
        )
        .unwrap();
        assert_eq!(
            since(&db, 0).unwrap(),
            [Entry {
                at_ms: 5_000,
                actor: "rom".into(),
                kind: "bus_remove".into(),
                subject: "HIGARA".into(),
                detail: json!({"label_removed": true})
            }]
        );
    }

    #[test]
    fn since_returns_only_newer_entries_oldest_first() {
        let (_dir, db) = journal();
        record(&db, 3_000, "a", "third", "s", json!({})).unwrap();
        record(&db, 1_000, "a", "first", "s", json!({})).unwrap();
        record(&db, 2_000, "a", "second", "s", json!({})).unwrap();
        assert_eq!(kinds(&since(&db, 0).unwrap()), ["first", "second", "third"]);
        assert_eq!(kinds(&since(&db, 2_000).unwrap()), ["second", "third"]);
        assert!(since(&db, 9_000).unwrap().is_empty());
    }

    #[test]
    fn a_start_records_version_config_hash_fleet_and_how_the_last_run_ended_and_the_host_is_named_later(
    ) {
        let (_dir, db) = journal();
        let first = record_start(&db, 1_000, "0.9.1", "abc123", "depot").unwrap();
        assert_eq!(
            (first.kind.as_str(), first.actor.as_str()),
            ("start", "coordinator")
        );
        assert_eq!(first.detail["version"], "0.9.1");
        assert_eq!(first.detail["config_hash"], "abc123");
        assert_eq!(first.detail["fleet"], "depot");
        assert_eq!(first.detail["previous_stop"], "none");
        assert!(first.detail["host"].is_null());
        set_start_host(&db, "HIGARA").unwrap();
        assert_eq!(since(&db, 0).unwrap()[0].detail["host"], "HIGARA");
    }

    #[test]
    fn a_start_after_a_recorded_stop_says_the_last_run_stopped_cleanly_and_with_which_signal() {
        let (_dir, db) = journal();
        record_start(&db, 1_000, "v", "h", "p").unwrap();
        record_stop(&db, 2_000, "SIGTERM").unwrap();
        let again = record_start(&db, 3_000, "v", "h", "p").unwrap();
        assert_eq!(again.detail["previous_stop"], "clean");
        let all = since(&db, 0).unwrap();
        assert_eq!(kinds(&all), ["start", "stop", "start"]);
        assert_eq!(all[1].detail["signal"], "SIGTERM");
    }

    #[test]
    fn a_start_with_no_stop_before_it_is_marked_unclean_and_doctor_warns_about_it() {
        let (_dir, db) = journal();
        record_start(&db, 1_000, "v", "h", "p").unwrap();
        assert_eq!(last_start_warning(&db).unwrap(), None);
        let again = record_start(&db, 9_000, "v", "h", "p").unwrap();
        assert_eq!(again.detail["previous_stop"], "unclean");
        let warning = last_start_warning(&db).unwrap().expect("a warning");
        assert!(warning.contains("no known cause"), "{warning}");
    }

    #[test]
    fn a_clean_restart_nobody_gave_a_reason_for_is_warned_about() {
        let (_dir, db) = journal();
        record_start(&db, 1_000, "v", "h", "p").unwrap();
        record_stop(&db, 2_000, "SIGTERM").unwrap();
        let again = record_start(&db, 3_000, "v", "h", "p").unwrap();
        assert!(again.detail["intent"].is_null());
        let warning = last_start_warning(&db).unwrap().expect("a warning");
        assert!(warning.contains("no recorded intent"), "{warning}");
    }

    #[test]
    fn a_restart_with_a_recorded_intent_carries_it_and_is_not_warned_about() {
        let (_dir, db) = journal();
        record_start(&db, 1_000, "v", "h", "p").unwrap();
        record_intent(&db, 1_500, "rom", "image step").unwrap();
        record_stop(&db, 2_000, "SIGTERM").unwrap();
        let again = record_start(&db, 3_000, "v", "h", "p").unwrap();
        assert_eq!(again.detail["intent"]["reason"], "image step");
        assert_eq!(again.detail["intent"]["actor"], "rom");
        assert_eq!(last_start_warning(&db).unwrap(), None);
    }

    #[test]
    fn an_intent_is_used_by_one_start_only() {
        let (_dir, db) = journal();
        record_start(&db, 1_000, "v", "h", "p").unwrap();
        record_intent(&db, 1_500, "rom", "image step").unwrap();
        record_stop(&db, 2_000, "SIGTERM").unwrap();
        record_start(&db, 3_000, "v", "h", "p").unwrap();
        record_stop(&db, 4_000, "SIGTERM").unwrap();
        let third = record_start(&db, 5_000, "v", "h", "p").unwrap();
        assert!(third.detail["intent"].is_null());
    }

    #[test]
    fn the_first_start_of_a_journal_needs_no_intent() {
        let (_dir, db) = journal();
        record_start(&db, 1_000, "v", "h", "p").unwrap();
        assert_eq!(last_start_warning(&db).unwrap(), None);
    }
}
