use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;
use std::time::Duration;

use busfactory_rigyard_journal::schema::HostLimit;
use rusqlite::types::Type;
use rusqlite::{params, Connection, OptionalExtension, Row, Transaction, TransactionBehavior};
use serde::de::DeserializeOwned;
use serde_json::json;
use uuid::Uuid;

use crate::error::{Error, Result};
use crate::model::{
    Admitted, Event, Fairness, HostView, Limits, Probe, ProbeResult, Refusal, Status, Submission,
    Tick, Who,
};
use crate::plan::{
    blocked, plan, reservation_id, usage_keys, weight, Decision, Held, HostState, Waiting, World,
};

const ADMITTED_COLUMNS: &str =
    "reservation_id, job_id, attempt, host_id, generation, limit_in_force, running_before";

fn int(value: u64) -> i64 {
    i64::try_from(value).unwrap_or(i64::MAX)
}

fn uint(value: i64) -> u64 {
    u64::try_from(value).unwrap_or(0)
}

fn small(value: i64) -> u32 {
    u32::try_from(value).unwrap_or(0)
}

fn column_error(
    index: usize,
    error: impl std::error::Error + Send + Sync + 'static,
) -> rusqlite::Error {
    rusqlite::Error::FromSqlConversionFailure(index, Type::Text, Box::new(error))
}

fn json_column<T: DeserializeOwned>(row: &Row, index: usize) -> rusqlite::Result<T> {
    serde_json::from_str(&row.get::<_, String>(index)?).map_err(|e| column_error(index, e))
}

fn uuid_column(row: &Row, index: usize) -> rusqlite::Result<Uuid> {
    Uuid::parse_str(&row.get::<_, String>(index)?).map_err(|e| column_error(index, e))
}

fn admitted_row(row: &Row) -> rusqlite::Result<Admitted> {
    let host_id: String = row.get(3)?;
    Ok(Admitted {
        job_id: uuid_column(row, 1)?,
        attempt: small(row.get(2)?),
        reservation_id: row.get(0)?,
        host_limit: HostLimit {
            scope: host_id.clone(),
            generation: uint(row.get(4)?),
            limit_in_force: small(row.get(5)?),
            running_before: small(row.get(6)?),
        },
        host_id,
    })
}

fn event(db: &Connection, tick: Tick, kind: &str, subject: &str, detail: &str) -> Result<i64> {
    db.execute(
        "INSERT INTO events (tick, kind, subject, detail) VALUES (?1, ?2, ?3, ?4)",
        params![int(tick), kind, subject, detail],
    )?;
    Ok(db.last_insert_rowid())
}

fn meta(db: &Connection, key: &str) -> Result<Option<String>> {
    Ok(db
        .query_row("SELECT value FROM meta WHERE key = ?1", [key], |r| r.get(0))
        .optional()?)
}

fn fairness_of(db: &Connection) -> Result<Fairness> {
    match meta(db, "fairness")? {
        Some(text) => Ok(serde_json::from_str(&text)?),
        None => Ok(Fairness::default()),
    }
}

fn load_world(db: &Connection) -> Result<World> {
    let mut hosts: Vec<HostState> = db
        .prepare(
            "SELECT host_id, nano_cpus, memory_bytes, gpus, devices, labels, taken, failure_tick,
                    failure_reason, slots, headroom_nano_cpus, headroom_memory_bytes, max_probe_age
             FROM hosts ORDER BY host_id",
        )?
        .query_map([], |r| {
            let id: String = r.get(0)?;
            let failure = match (r.get::<_, Option<i64>>(7)?, r.get::<_, Option<String>>(8)?) {
                (Some(tick), Some(reason)) => Some((uint(tick), reason)),
                _ => None,
            };
            Ok(HostState {
                probe: Probe {
                    machine_id: id.clone(),
                    taken: uint(r.get(6)?),
                    nano_cpus: uint(r.get(1)?),
                    memory_bytes: uint(r.get(2)?),
                    gpus: small(r.get(3)?),
                    devices: json_column(r, 4)?,
                    labels: json_column(r, 5)?,
                },
                id,
                aliases: BTreeSet::new(),
                failure,
                limits: Limits {
                    slots: small(r.get(9)?),
                    headroom_nano_cpus: uint(r.get(10)?),
                    headroom_memory_bytes: uint(r.get(11)?),
                    max_probe_age: uint(r.get(12)?),
                },
                held: Vec::new(),
            })
        })?
        .collect::<rusqlite::Result<_>>()?;

    let mut unresolved = BTreeMap::new();
    let mut alias_rows =
        db.prepare("SELECT alias, host_id, failure_tick, failure_reason FROM aliases")?;
    let mut rows = alias_rows.query([])?;
    while let Some(r) = rows.next()? {
        let alias: String = r.get(0)?;
        match r.get::<_, Option<String>>(1)? {
            Some(host) => {
                if let Some(h) = hosts.iter_mut().find(|h| h.id == host) {
                    h.aliases.insert(alias);
                }
            }
            None => {
                let failure = match (r.get::<_, Option<i64>>(2)?, r.get::<_, Option<String>>(3)?) {
                    (Some(tick), Some(reason)) => Some((uint(tick), reason)),
                    _ => None,
                };
                unresolved.insert(alias, failure);
            }
        }
    }

    for host in &mut hosts {
        host.held = db
            .prepare(
                "SELECT reservation_id, nano_cpus, memory_bytes, slots, gpus, devices
                 FROM reservations WHERE host_id = ?1 AND release_seq IS NULL ORDER BY admit_seq",
            )?
            .query_map([&host.id], |r| {
                Ok(Held {
                    reservation_id: r.get(0)?,
                    nano_cpus: uint(r.get(1)?),
                    memory_bytes: uint(r.get(2)?),
                    slots: small(r.get(3)?),
                    gpus: small(r.get(4)?),
                    devices: json_column(r, 5)?,
                })
            })?
            .collect::<rusqlite::Result<_>>()?;
    }

    let waiting = db
        .prepare(
            "SELECT job_id, attempt, seq, project, principal, agent, priority, request, enqueued
             FROM tickets WHERE state = 'queued' ORDER BY seq",
        )?
        .query_map([], |r| {
            Ok(Waiting {
                job_id: uuid_column(r, 0)?,
                attempt: small(r.get(1)?),
                seq: uint(r.get(2)?),
                who: Who {
                    project: r.get(3)?,
                    principal: r.get(4)?,
                    agent: r.get(5)?,
                },
                priority: json_column(r, 6)?,
                request: json_column(r, 7)?,
                enqueued: uint(r.get(8)?),
            })
        })?
        .collect::<rusqlite::Result<_>>()?;

    let usage = db
        .prepare("SELECT key, amount FROM usage")?
        .query_map([], |r| Ok((r.get::<_, String>(0)?, uint(r.get(1)?))))?
        .collect::<rusqlite::Result<_>>()?;

    Ok(World {
        fairness: fairness_of(db)?,
        hosts,
        unresolved,
        waiting,
        usage,
    })
}

fn status_in(db: &Connection, job_id: Uuid, attempt: u32, now: Tick) -> Result<Status> {
    let row: Option<(String, Option<String>)> = db
        .query_row(
            "SELECT state, refusal FROM tickets WHERE job_id = ?1 AND attempt = ?2",
            params![job_id.to_string(), attempt],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )
        .optional()?;
    let Some((state, refusal)) = row else {
        return Err(Error::NotFound(format!("ticket {job_id}/{attempt}")));
    };
    match state.as_str() {
        "admitted" => Ok(Status::Admitted(db.query_row(
            &format!("SELECT {ADMITTED_COLUMNS} FROM reservations WHERE reservation_id = ?1"),
            [reservation_id(job_id, attempt)],
            admitted_row,
        )?)),
        "refused" => Ok(Status::Refused(serde_json::from_str(
            refusal.as_deref().unwrap_or("[]"),
        )?)),
        "released" => Ok(Status::Released),
        "cancelled" => Ok(Status::Cancelled),
        _ => {
            let verdicts = plan(&load_world(db)?, now);
            let verdict = verdicts
                .into_iter()
                .find(|v| v.job_id == job_id && v.attempt == attempt)
                .ok_or_else(|| {
                    Error::State(format!("ticket {job_id}/{attempt} was not planned"))
                })?;
            Ok(match verdict.decision {
                Decision::Admit(_) => Status::Ready,
                Decision::Wait(reason) => Status::Queued(reason),
                Decision::Refuse(list) => Status::Refused(list),
            })
        }
    }
}

fn refuse(db: &Connection, now: Tick, job_id: Uuid, attempt: u32, list: &[Refusal]) -> Result<()> {
    db.execute(
        "UPDATE tickets SET state = 'refused', refusal = ?3 WHERE job_id = ?1 AND attempt = ?2",
        params![job_id.to_string(), attempt, serde_json::to_string(list)?],
    )?;
    let text: Vec<String> = list.iter().map(Refusal::to_string).collect();
    event(
        db,
        now,
        "REFUSE",
        &reservation_id(job_id, attempt),
        &text.join("; "),
    )?;
    Ok(())
}

pub struct Ledger {
    db: Connection,
    generation: u64,
}

impl Ledger {
    pub fn open(path: &Path) -> Result<Self> {
        const VERSION: u32 = 1;
        const BASELINE: &str = "
            CREATE TABLE meta (key TEXT PRIMARY KEY, value TEXT NOT NULL);
            CREATE TABLE hosts (
                host_id TEXT PRIMARY KEY,
                nano_cpus INTEGER NOT NULL CHECK (nano_cpus >= 0),
                memory_bytes INTEGER NOT NULL CHECK (memory_bytes >= 0),
                gpus INTEGER NOT NULL CHECK (gpus >= 0),
                devices TEXT NOT NULL,
                labels TEXT NOT NULL,
                taken INTEGER NOT NULL CHECK (taken >= 0),
                failure_tick INTEGER,
                failure_reason TEXT,
                slots INTEGER NOT NULL CHECK (slots >= 0),
                headroom_nano_cpus INTEGER NOT NULL CHECK (headroom_nano_cpus >= 0),
                headroom_memory_bytes INTEGER NOT NULL CHECK (headroom_memory_bytes >= 0),
                max_probe_age INTEGER NOT NULL CHECK (max_probe_age >= 0)
            );
            CREATE TABLE aliases (
                alias TEXT PRIMARY KEY,
                host_id TEXT REFERENCES hosts (host_id),
                failure_tick INTEGER,
                failure_reason TEXT
            );
            CREATE TABLE tickets (
                job_id TEXT NOT NULL,
                attempt INTEGER NOT NULL,
                seq INTEGER NOT NULL UNIQUE,
                project TEXT NOT NULL,
                principal TEXT NOT NULL,
                agent TEXT NOT NULL,
                priority TEXT NOT NULL,
                request TEXT NOT NULL,
                enqueued INTEGER NOT NULL,
                state TEXT NOT NULL CHECK (state IN ('queued', 'admitted', 'refused', 'released', 'cancelled')),
                refusal TEXT,
                PRIMARY KEY (job_id, attempt)
            );
            CREATE TABLE reservations (
                reservation_id TEXT PRIMARY KEY,
                job_id TEXT NOT NULL,
                attempt INTEGER NOT NULL,
                host_id TEXT NOT NULL REFERENCES hosts (host_id),
                nano_cpus INTEGER NOT NULL CHECK (nano_cpus >= 0),
                memory_bytes INTEGER NOT NULL CHECK (memory_bytes >= 0),
                slots INTEGER NOT NULL CHECK (slots >= 1),
                gpus INTEGER NOT NULL CHECK (gpus >= 0),
                devices TEXT NOT NULL,
                generation INTEGER NOT NULL,
                limit_in_force INTEGER NOT NULL,
                running_before INTEGER NOT NULL CHECK (running_before >= 0),
                cpu_before INTEGER NOT NULL CHECK (cpu_before >= 0),
                allowed_cpu INTEGER NOT NULL,
                memory_before INTEGER NOT NULL CHECK (memory_before >= 0),
                allowed_memory INTEGER NOT NULL,
                gpus_before INTEGER NOT NULL CHECK (gpus_before >= 0),
                gpus_have INTEGER NOT NULL,
                admit_seq INTEGER NOT NULL UNIQUE,
                release_seq INTEGER,
                FOREIGN KEY (job_id, attempt) REFERENCES tickets (job_id, attempt)
            );
            CREATE TABLE device_holds (
                host_id TEXT NOT NULL,
                device TEXT NOT NULL,
                reservation_id TEXT NOT NULL REFERENCES reservations (reservation_id),
                PRIMARY KEY (host_id, device)
            );
            CREATE TABLE usage (key TEXT PRIMARY KEY, amount INTEGER NOT NULL CHECK (amount >= 0));
            CREATE TABLE events (
                seq INTEGER PRIMARY KEY AUTOINCREMENT,
                tick INTEGER NOT NULL,
                kind TEXT NOT NULL,
                subject TEXT NOT NULL,
                detail TEXT NOT NULL
            );
        ";
        let mut db = Connection::open(path)?;
        db.busy_timeout(Duration::from_secs(60))?;
        db.pragma_update(None, "journal_mode", "WAL")?;
        db.pragma_update(None, "synchronous", "FULL")?;
        db.pragma_update(None, "foreign_keys", true)?;
        let tx = Transaction::new(&mut db, TransactionBehavior::Immediate)?;
        let version: u32 = tx.pragma_query_value(None, "user_version", |r| r.get(0))?;
        if version > VERSION {
            return Err(Error::State(format!(
                "{} was written by a newer build, ledger version {version}",
                path.display()
            )));
        }
        if version == 0 {
            tx.execute_batch(BASELINE)?;
            tx.execute(
                "INSERT INTO meta (key, value) VALUES ('generation', '1')",
                [],
            )?;
            tx.pragma_update(None, "user_version", VERSION)?;
        }
        tx.commit()?;
        let generation = Self::stored_generation(&db)?;
        Ok(Self { db, generation })
    }

    fn stored_generation(db: &Connection) -> Result<u64> {
        meta(db, "generation")?
            .and_then(|text| text.parse().ok())
            .ok_or_else(|| Error::State("the ledger has no owner generation".into()))
    }

    fn write<T>(&mut self, f: impl FnOnce(&Transaction, u64) -> Result<T>) -> Result<T> {
        let tx = Transaction::new(&mut self.db, TransactionBehavior::Immediate)?;
        let current = Self::stored_generation(&tx)?;
        if current != self.generation {
            return Err(Error::Fenced {
                adopted: self.generation,
                current,
            });
        }
        let value = f(&tx, current)?;
        tx.commit()?;
        Ok(value)
    }

    fn read<T>(&self, f: impl FnOnce(&Connection) -> Result<T>) -> Result<T> {
        let tx = self.db.unchecked_transaction()?;
        f(&tx)
    }

    pub fn generation(&self) -> u64 {
        self.generation
    }

    pub fn current_generation(&self) -> Result<u64> {
        Self::stored_generation(&self.db)
    }

    pub fn claim_generation(&mut self, now: Tick) -> Result<u64> {
        let tx = Transaction::new(&mut self.db, TransactionBehavior::Immediate)?;
        let next = Self::stored_generation(&tx)? + 1;
        tx.execute(
            "UPDATE meta SET value = ?1 WHERE key = 'generation'",
            [next.to_string()],
        )?;
        event(&tx, now, "CLAIM", &next.to_string(), "")?;
        tx.commit()?;
        self.generation = next;
        Ok(next)
    }

    pub fn is_closed(&self) -> Result<bool> {
        self.read(|db| Ok(meta(db, "closed")?.as_deref() == Some("1")))
    }

    pub fn set_closed(&mut self, closed: bool, now: Tick) -> Result<()> {
        self.write(|tx, _| {
            tx.execute(
                "INSERT INTO meta (key, value) VALUES ('closed', ?1)
                 ON CONFLICT (key) DO UPDATE SET value = excluded.value",
                [if closed { "1" } else { "0" }],
            )?;
            event(tx, now, if closed { "CLOSE" } else { "OPEN" }, "", "")?;
            Ok(())
        })
    }

    pub fn fairness(&self) -> Result<Fairness> {
        fairness_of(&self.db)
    }

    pub fn set_fairness(&mut self, fairness: &Fairness) -> Result<()> {
        self.write(|tx, _| {
            let text = serde_json::to_string(fairness)?;
            tx.execute(
                "INSERT INTO meta (key, value) VALUES ('fairness', ?1)
                 ON CONFLICT (key) DO UPDATE SET value = excluded.value",
                [&text],
            )?;
            event(tx, 0, "FAIRNESS", "fairness", &text)?;
            Ok(())
        })
    }

    pub fn record_probe(&mut self, alias: &str, result: &ProbeResult, now: Tick) -> Result<()> {
        if alias.is_empty() {
            return Err(Error::Invalid("an alias cannot be empty".into()));
        }
        self.write(|tx, _| match result {
            ProbeResult::Reported(probe) => {
                if probe.machine_id.is_empty() {
                    return Err(Error::Invalid("a probe needs a machine id".into()));
                }
                let known: Option<Option<String>> = tx
                    .query_row("SELECT host_id FROM aliases WHERE alias = ?1", [alias], |r| r.get(0))
                    .optional()?;
                let stored_taken: Option<i64> = tx
                    .query_row(
                        "SELECT taken FROM hosts WHERE host_id = ?1",
                        [&probe.machine_id],
                        |r| r.get(0),
                    )
                    .optional()?;
                let devices = serde_json::to_string(&probe.devices)?;
                let labels = serde_json::to_string(&probe.labels)?;
                match stored_taken {
                    None => {
                        let cores = (probe.nano_cpus / 1_000_000_000).max(1);
                        tx.execute(
                            "INSERT INTO hosts (host_id, nano_cpus, memory_bytes, gpus, devices, labels, taken,
                                slots, headroom_nano_cpus, headroom_memory_bytes, max_probe_age)
                             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, 60)",
                            params![
                                probe.machine_id,
                                int(probe.nano_cpus),
                                int(probe.memory_bytes),
                                probe.gpus,
                                devices,
                                labels,
                                int(probe.taken),
                                int(cores),
                                if cores >= 4 { 1_000_000_000 } else { 0 },
                                int(probe.memory_bytes / 8),
                            ],
                        )?;
                    }
                    Some(taken) if uint(taken) <= probe.taken => {
                        tx.execute(
                            "UPDATE hosts SET nano_cpus = ?2, memory_bytes = ?3, gpus = ?4, devices = ?5,
                                labels = ?6, taken = ?7, failure_tick = NULL, failure_reason = NULL
                             WHERE host_id = ?1",
                            params![
                                probe.machine_id,
                                int(probe.nano_cpus),
                                int(probe.memory_bytes),
                                probe.gpus,
                                devices,
                                labels,
                                int(probe.taken),
                            ],
                        )?;
                    }
                    Some(_) => {
                        event(
                            tx,
                            now,
                            "PROBE_IGNORED",
                            alias,
                            &format!("taken {} is older than the stored probe", probe.taken),
                        )?;
                    }
                }
                if let Some(Some(old)) = &known {
                    if *old != probe.machine_id {
                        event(
                            tx,
                            now,
                            "ALIAS",
                            alias,
                            &format!("{old} -> {}", probe.machine_id),
                        )?;
                    }
                }
                tx.execute(
                    "INSERT INTO aliases (alias, host_id) VALUES (?1, ?2)
                     ON CONFLICT (alias) DO UPDATE SET host_id = excluded.host_id,
                        failure_tick = NULL, failure_reason = NULL",
                    params![alias, probe.machine_id],
                )?;
                if stored_taken.is_none_or(|taken| uint(taken) <= probe.taken) {
                    event(
                        tx,
                        now,
                        "PROBE",
                        &probe.machine_id,
                        &format!("via {alias}, taken {}", probe.taken),
                    )?;
                }
                Ok(())
            }
            ProbeResult::Failed { reason } => {
                let host: Option<Option<String>> = tx
                    .query_row("SELECT host_id FROM aliases WHERE alias = ?1", [alias], |r| r.get(0))
                    .optional()?;
                match host.flatten() {
                    Some(host) => {
                        tx.execute(
                            "UPDATE hosts SET failure_tick = ?2, failure_reason = ?3 WHERE host_id = ?1",
                            params![host, int(now), reason],
                        )?;
                    }
                    None => {
                        tx.execute(
                            "INSERT INTO aliases (alias, host_id, failure_tick, failure_reason)
                             VALUES (?1, NULL, ?2, ?3)
                             ON CONFLICT (alias) DO UPDATE SET failure_tick = excluded.failure_tick,
                                failure_reason = excluded.failure_reason",
                            params![alias, int(now), reason],
                        )?;
                    }
                }
                event(tx, now, "PROBE_FAILED", alias, reason)?;
                Ok(())
            }
        })
    }

    pub fn set_limits(&mut self, alias: &str, limits: &Limits, now: Tick) -> Result<()> {
        self.write(|tx, _| {
            let host: Option<String> = tx
                .query_row(
                    "SELECT host_id FROM aliases WHERE alias = ?1 AND host_id IS NOT NULL",
                    [alias],
                    |r| r.get(0),
                )
                .optional()?;
            let host = match host {
                Some(host) => host,
                None => tx
                    .query_row(
                        "SELECT host_id FROM hosts WHERE host_id = ?1",
                        [alias],
                        |r| r.get(0),
                    )
                    .optional()?
                    .ok_or_else(|| Error::NotFound(format!("host or alias {alias}")))?,
            };
            tx.execute(
                "UPDATE hosts SET slots = ?2, headroom_nano_cpus = ?3, headroom_memory_bytes = ?4,
                    max_probe_age = ?5 WHERE host_id = ?1",
                params![
                    host,
                    limits.slots,
                    int(limits.headroom_nano_cpus),
                    int(limits.headroom_memory_bytes),
                    int(limits.max_probe_age),
                ],
            )?;
            event(tx, now, "LIMIT", &host, &serde_json::to_string(limits)?)?;
            Ok(())
        })
    }

    pub fn submit(&mut self, submission: &Submission, now: Tick) -> Result<Status> {
        let mut request = submission.request.clone();
        if request.slots == 0 {
            return Err(Error::Invalid("a request needs at least one slot".into()));
        }
        if submission.who.project.is_empty() || submission.who.principal.is_empty() {
            return Err(Error::Invalid(
                "a submission needs a project and a principal".into(),
            ));
        }
        request.devices.sort();
        request.devices.dedup();
        request.requires.sort();
        request.requires.dedup();
        self.write(|tx, _| {
            let (job_id, attempt) = (submission.job_id, submission.attempt);
            let exists: bool = tx.query_row(
                "SELECT EXISTS (SELECT 1 FROM tickets WHERE job_id = ?1 AND attempt = ?2)",
                params![job_id.to_string(), attempt],
                |r| r.get(0),
            )?;
            if exists {
                return status_in(tx, job_id, attempt, now);
            }
            let mut active: BTreeSet<String> = BTreeSet::new();
            let mut queued = tx
                .prepare("SELECT project, principal, agent FROM tickets WHERE state = 'queued'")?;
            let mut rows = queued.query([])?;
            while let Some(r) = rows.next()? {
                active.extend(usage_keys(&Who {
                    project: r.get(0)?,
                    principal: r.get(1)?,
                    agent: r.get(2)?,
                }));
            }
            let used = |key: &str| -> Result<u64> {
                Ok(tx
                    .query_row("SELECT amount FROM usage WHERE key = ?1", [key], |r| r.get(0))
                    .optional()?
                    .map_or(0, uint))
            };
            for key in usage_keys(&submission.who) {
                if active.contains(&key) {
                    continue;
                }
                let mut floor: Option<u64> = None;
                for other in active.iter().filter(|k| k.starts_with(&key[..2])) {
                    let amount = used(other)?;
                    floor = Some(floor.map_or(amount, |f| f.min(amount)));
                }
                if let Some(floor) = floor.filter(|f| *f > used(&key).unwrap_or(0)) {
                    tx.execute(
                        "INSERT INTO usage (key, amount) VALUES (?1, ?2)
                         ON CONFLICT (key) DO UPDATE SET amount = excluded.amount",
                        params![key, int(floor)],
                    )?;
                }
            }
            drop(rows);
            drop(queued);
            tx.execute(
                "INSERT INTO tickets (job_id, attempt, seq, project, principal, agent, priority, request,
                    enqueued, state)
                 VALUES (?1, ?2, (SELECT COALESCE(MAX(seq), 0) + 1 FROM tickets), ?3, ?4, ?5, ?6, ?7, ?8, 'queued')",
                params![
                    job_id.to_string(),
                    attempt,
                    submission.who.project,
                    submission.who.principal,
                    submission.who.agent,
                    serde_json::to_string(&submission.priority)?,
                    serde_json::to_string(&request)?,
                    int(now),
                ],
            )?;
            event(
                tx,
                now,
                "SUBMIT",
                &reservation_id(job_id, attempt),
                &format!(
                    "{}/{}/{}",
                    submission.who.project, submission.who.principal, submission.who.agent
                ),
            )?;
            let status = status_in(tx, job_id, attempt, now)?;
            if let Status::Refused(list) = &status {
                refuse(tx, now, job_id, attempt, list)?;
            }
            Ok(status)
        })
    }

    pub fn admit(&mut self, now: Tick) -> Result<Vec<Admitted>> {
        self.write(|tx, generation| {
            if meta(tx, "closed")?.as_deref() == Some("1") {
                return Ok(Vec::new());
            }
            let world = load_world(tx)?;
            let by_ticket: BTreeMap<(Uuid, u32), &Waiting> = world
                .waiting
                .iter()
                .map(|w| ((w.job_id, w.attempt), w))
                .collect();
            let mut admitted = Vec::new();
            for verdict in plan(&world, now) {
                match verdict.decision {
                    Decision::Admit(grant) => {
                        let waiting = by_ticket[&(verdict.job_id, verdict.attempt)];
                        let request = &waiting.request;
                        let id = reservation_id(verdict.job_id, verdict.attempt);
                        let seq = event(
                            tx,
                            now,
                            "ADMIT",
                            &id,
                            &json!({
                                "host": grant.host_id,
                                "slots": request.slots,
                                "nano_cpus": request.nano_cpus,
                                "memory_bytes": request.memory_bytes,
                                "gpus": request.gpus,
                                "limit_in_force": grant.limit_in_force,
                                "running_before": grant.running_before,
                            })
                            .to_string(),
                        )?;
                        tx.execute(
                            "INSERT INTO reservations (reservation_id, job_id, attempt, host_id, nano_cpus,
                                memory_bytes, slots, gpus, devices, generation, limit_in_force, running_before,
                                cpu_before, allowed_cpu, memory_before, allowed_memory, gpus_before, gpus_have,
                                admit_seq)
                             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14, ?15, ?16, ?17,
                                ?18, ?19)",
                            params![
                                id,
                                verdict.job_id.to_string(),
                                verdict.attempt,
                                grant.host_id,
                                int(request.nano_cpus),
                                int(request.memory_bytes),
                                request.slots,
                                request.gpus,
                                serde_json::to_string(&request.devices)?,
                                int(generation),
                                grant.limit_in_force,
                                grant.running_before,
                                int(grant.nano_cpus_before),
                                int(grant.allowed_nano_cpus),
                                int(grant.memory_before),
                                int(grant.allowed_memory),
                                grant.gpus_before,
                                grant.gpus_have,
                                seq,
                            ],
                        )?;
                        for device in &request.devices {
                            tx.execute(
                                "INSERT INTO device_holds (host_id, device, reservation_id) VALUES (?1, ?2, ?3)",
                                params![grant.host_id, device, id],
                            )?;
                        }
                        tx.execute(
                            "UPDATE tickets SET state = 'admitted' WHERE job_id = ?1 AND attempt = ?2",
                            params![verdict.job_id.to_string(), verdict.attempt],
                        )?;
                        for key in usage_keys(&waiting.who) {
                            tx.execute(
                                "INSERT INTO usage (key, amount) VALUES (?1, ?2)
                                 ON CONFLICT (key) DO UPDATE SET amount = amount + excluded.amount",
                                params![key, int(weight(request))],
                            )?;
                        }
                        admitted.push(Admitted {
                            job_id: verdict.job_id,
                            attempt: verdict.attempt,
                            reservation_id: id,
                            host_limit: HostLimit {
                                scope: grant.host_id.clone(),
                                generation,
                                limit_in_force: grant.limit_in_force,
                                running_before: grant.running_before,
                            },
                            host_id: grant.host_id,
                        });
                    }
                    Decision::Refuse(list) => {
                        refuse(tx, now, verdict.job_id, verdict.attempt, &list)?;
                    }
                    Decision::Wait(_) => {}
                }
            }
            Ok(admitted)
        })
    }

    pub fn status(&self, job_id: Uuid, attempt: u32, now: Tick) -> Result<Status> {
        self.read(|db| status_in(db, job_id, attempt, now))
    }

    pub fn release(&mut self, reservation_id: &str, now: Tick) -> Result<bool> {
        self.write(|tx, _| {
            let row: Option<(String, i64, Option<i64>)> = tx
                .query_row(
                    "SELECT job_id, attempt, release_seq FROM reservations WHERE reservation_id = ?1",
                    [reservation_id],
                    |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
                )
                .optional()?;
            let Some((job_id, attempt, released)) = row else {
                return Err(Error::NotFound(format!("reservation {reservation_id}")));
            };
            if released.is_some() {
                return Ok(false);
            }
            let seq = event(tx, now, "RELEASE", reservation_id, "")?;
            tx.execute(
                "UPDATE reservations SET release_seq = ?2 WHERE reservation_id = ?1",
                params![reservation_id, seq],
            )?;
            tx.execute(
                "DELETE FROM device_holds WHERE reservation_id = ?1",
                [reservation_id],
            )?;
            tx.execute(
                "UPDATE tickets SET state = 'released' WHERE job_id = ?1 AND attempt = ?2",
                params![job_id, attempt],
            )?;
            Ok(true)
        })
    }

    pub fn cancel(&mut self, job_id: Uuid, attempt: u32, now: Tick) -> Result<()> {
        self.write(|tx, _| {
            let state: Option<String> = tx
                .query_row(
                    "SELECT state FROM tickets WHERE job_id = ?1 AND attempt = ?2",
                    params![job_id.to_string(), attempt],
                    |r| r.get(0),
                )
                .optional()?;
            match state.as_deref() {
                None => Err(Error::NotFound(format!("ticket {job_id}/{attempt}"))),
                Some("queued") => {
                    tx.execute(
                        "UPDATE tickets SET state = 'cancelled' WHERE job_id = ?1 AND attempt = ?2",
                        params![job_id.to_string(), attempt],
                    )?;
                    event(tx, now, "CANCEL", &reservation_id(job_id, attempt), "")?;
                    Ok(())
                }
                Some("admitted") => Err(Error::State(
                    "the job holds a reservation, release it once the process has ended".into(),
                )),
                Some(_) => Ok(()),
            }
        })
    }

    pub fn active(&self) -> Result<Vec<Admitted>> {
        self.read(|db| {
            Ok(db
                .prepare(&format!(
                    "SELECT {ADMITTED_COLUMNS} FROM reservations WHERE release_seq IS NULL ORDER BY admit_seq"
                ))?
                .query_map([], admitted_row)?
                .collect::<rusqlite::Result<_>>()?)
        })
    }

    pub fn hosts(&self, now: Tick) -> Result<Vec<HostView>> {
        self.read(|db| {
            Ok(load_world(db)?
                .hosts
                .into_iter()
                .map(|host| {
                    let allowed_cpu = host
                        .probe
                        .nano_cpus
                        .saturating_sub(host.limits.headroom_nano_cpus);
                    let allowed_memory = host
                        .probe
                        .memory_bytes
                        .saturating_sub(host.limits.headroom_memory_bytes);
                    let mut devices_held: Vec<(String, String)> = host
                        .held
                        .iter()
                        .flat_map(|h| {
                            h.devices
                                .iter()
                                .map(|d| (d.clone(), h.reservation_id.clone()))
                        })
                        .collect();
                    devices_held.sort();
                    HostView {
                        probe_age: Some(now.saturating_sub(host.probe.taken)),
                        blocked: blocked(&host, now),
                        nano_cpus: host.probe.nano_cpus,
                        memory_bytes: host.probe.memory_bytes,
                        gpus: host.probe.gpus,
                        slots_in_use: host.held.iter().map(|h| h.slots).sum(),
                        nano_cpus_free: allowed_cpu
                            .saturating_sub(host.held.iter().map(|h| h.nano_cpus).sum()),
                        memory_free: allowed_memory
                            .saturating_sub(host.held.iter().map(|h| h.memory_bytes).sum()),
                        gpus_free: host
                            .probe
                            .gpus
                            .saturating_sub(host.held.iter().map(|h| h.gpus).sum()),
                        devices_held,
                        aliases: host.aliases.into_iter().collect(),
                        limits: host.limits,
                        host_id: host.id,
                    }
                })
                .collect())
        })
    }

    pub fn events(&self) -> Result<Vec<Event>> {
        self.read(|db| {
            Ok(db
                .prepare("SELECT seq, tick, kind, subject, detail FROM events ORDER BY seq")?
                .query_map([], |r| {
                    Ok(Event {
                        seq: uint(r.get(0)?),
                        tick: uint(r.get(1)?),
                        kind: r.get(2)?,
                        subject: r.get(3)?,
                        detail: r.get(4)?,
                    })
                })?
                .collect::<rusqlite::Result<_>>()?)
        })
    }

    pub fn check(&self) -> Result<Vec<String>> {
        self.read(|db| {
            struct Row {
                id: String,
                host: String,
                slots: i64,
                cpu: i64,
                memory: i64,
                gpus: i64,
                limit: i64,
                before: [i64; 4],
                allowed: [i64; 3],
                admit: i64,
                release: Option<i64>,
            }
            let rows: Vec<Row> = db
                .prepare(
                    "SELECT reservation_id, host_id, slots, nano_cpus, memory_bytes, gpus, limit_in_force,
                        running_before, cpu_before, memory_before, gpus_before, allowed_cpu, allowed_memory,
                        gpus_have, admit_seq, release_seq
                     FROM reservations ORDER BY admit_seq",
                )?
                .query_map([], |r| {
                    Ok(Row {
                        id: r.get(0)?,
                        host: r.get(1)?,
                        slots: r.get(2)?,
                        cpu: r.get(3)?,
                        memory: r.get(4)?,
                        gpus: r.get(5)?,
                        limit: r.get(6)?,
                        before: [r.get(7)?, r.get(8)?, r.get(9)?, r.get(10)?],
                        allowed: [r.get(11)?, r.get(12)?, r.get(13)?],
                        admit: r.get(14)?,
                        release: r.get(15)?,
                    })
                })?
                .collect::<rusqlite::Result<_>>()?;
            let mut problems = Vec::new();
            for r in &rows {
                let mut replay = [0i64; 4];
                for q in rows.iter().filter(|q| {
                    q.host == r.host
                        && q.admit < r.admit
                        && q.release.is_none_or(|released| released > r.admit)
                }) {
                    replay[0] += q.slots;
                    replay[1] += q.cpu;
                    replay[2] += q.memory;
                    replay[3] += q.gpus;
                }
                if replay != r.before {
                    problems.push(format!(
                        "{}: recorded {:?} running before it, the replay says {:?}",
                        r.id, r.before, replay
                    ));
                }
                if r.before[0] + r.slots > r.limit {
                    problems.push(format!("{}: started over the limit {}", r.id, r.limit));
                }
                if r.before[1] + r.cpu > r.allowed[0] {
                    problems.push(format!("{}: over the CPU allowed", r.id));
                }
                if r.before[2] + r.memory > r.allowed[1] {
                    problems.push(format!("{}: over the memory allowed", r.id));
                }
                if r.before[3] + r.gpus > r.allowed[2] {
                    problems.push(format!("{}: over the GPUs the host has", r.id));
                }
            }

            let holds: BTreeSet<(String, String, String)> = db
                .prepare("SELECT host_id, device, reservation_id FROM device_holds")?
                .query_map([], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))?
                .collect::<rusqlite::Result<_>>()?;
            let mut wanted = BTreeSet::new();
            let mut st = db.prepare(
                "SELECT reservation_id, host_id, devices FROM reservations WHERE release_seq IS NULL",
            )?;
            let mut open = st.query([])?;
            while let Some(r) = open.next()? {
                let devices: Vec<String> = json_column(r, 2)?;
                for device in devices {
                    wanted.insert((r.get::<_, String>(1)?, device, r.get::<_, String>(0)?));
                }
            }
            if holds != wanted {
                problems.push("device holds do not match the open reservations".into());
            }

            let mismatched: i64 = db.query_row(
                "SELECT COUNT(*) FROM tickets t WHERE
                   (t.state = 'admitted') <> EXISTS (
                     SELECT 1 FROM reservations r
                     WHERE r.job_id = t.job_id AND r.attempt = t.attempt AND r.release_seq IS NULL)",
                [],
                |r| r.get(0),
            )?;
            if mismatched != 0 {
                problems.push(format!(
                    "{mismatched} tickets disagree with their reservation about being admitted"
                ));
            }
            Ok(problems)
        })
    }
}
