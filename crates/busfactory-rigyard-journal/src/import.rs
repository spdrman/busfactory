use std::collections::BTreeMap;
use std::path::Path;

use rusqlite::{Connection, OpenFlags, OptionalExtension};
use serde::Serialize;
use serde_json::Value;
use uuid::Uuid;

use crate::classify::classify_depot_outcome;
use crate::error::{Error, Result};
use crate::journal::{ms, unms, Journal};
use crate::schema::{
    Arch, Artifact, Artifacts, Attempt, AttemptPhase, CommandSpec, Digest, DispatchIntent,
    EndEvidence, EnvEntry, Evidence, InputKind, InputRef, Job, LaunchFacts, Limits, OomEvidence,
    Outcome, OutcomeClass, Placement, Principal, PrincipalKind, Priority, ResourceRequest,
    SchemaVersion, Target, TargetKind, Toolchain, Trust, UnknownReason, Usage,
};

pub const DEPOT_BASELINE: u32 = 100;

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize)]
pub struct ImportReport {
    pub source: String,
    pub depot_journal_version: u32,
    pub passengers_in: u32,
    pub trips_in: u32,
    pub trips_with_report_in: u32,
    pub trips_by_state: BTreeMap<String, u32>,
    pub jobs_out: u32,
    pub attempts_out: u32,
    pub receipts_out: u32,
    pub already_imported: u32,
    pub downgraded_to_unknown: u32,
    pub receipts_by_class: BTreeMap<String, u32>,
    pub not_imported_rows: BTreeMap<String, u64>,
    pub refused: Vec<String>,
}

struct TripRow {
    id: String,
    number: u32,
    state: String,
    bus_id: Option<String>,
    created_ms: u64,
    updated_ms: u64,
    started_ms: Option<u64>,
    finished_ms: Option<u64>,
    outcome: Option<Value>,
    report: Option<Value>,
}

fn text(value: &Value, key: &str) -> Option<String> {
    value.get(key).and_then(Value::as_str).map(str::to_string)
}

fn number(value: &Value, key: &str) -> Option<u64> {
    value.get(key).and_then(Value::as_u64)
}

fn arch(name: &str) -> Option<Arch> {
    match name {
        "amd64" | "x86_64" => Some(Arch::Amd64),
        "arm64" | "aarch64" => Some(Arch::Arm64),
        _ => None,
    }
}

fn sha256(hex: &str) -> Option<Digest> {
    Digest::try_from(format!(
        "sha256:{}",
        hex.strip_prefix("sha256:").unwrap_or(hex)
    ))
    .ok()
}

fn job_from_request(
    source: &str,
    passenger: &str,
    principal: &str,
    key: &str,
    created_ms: u64,
    request: &Value,
) -> Job {
    let mut env: Vec<EnvEntry> = request
        .get("env")
        .and_then(Value::as_object)
        .map(|vars| {
            vars.keys()
                .map(|name| EnvEntry {
                    name: name.clone(),
                    value: None,
                    redacted: true,
                })
                .collect()
        })
        .unwrap_or_default();
    env.sort_by(|a, b| a.name.cmp(&b.name));
    let resources = request.get("resources").cloned().unwrap_or(Value::Null);
    let luggage = text(request, "luggage").and_then(|digest| sha256(&digest));
    Job {
        schema_version: SchemaVersion::CURRENT,
        job_id: Uuid::now_v7(),
        idempotency_key: key.to_string(),
        submitted_ms: created_ms,
        principal: Principal {
            name: principal.to_string(),
            kind: PrincipalKind::Unspecified,
            client: text(request, "driver"),
        },
        trust: Trust {
            project: text(request, "project").unwrap_or_else(|| "unlabelled".into()),
            project_trust_digest: None,
            rig: None,
        },
        wave: None,
        lane: None,
        command: CommandSpec {
            argv: request
                .get("argv")
                .and_then(Value::as_array)
                .map(|items| {
                    items
                        .iter()
                        .filter_map(|a| a.as_str().map(str::to_string))
                        .collect()
                })
                .unwrap_or_default(),
            cwd: text(request, "cwd").unwrap_or_else(|| ".".into()),
        },
        input: InputRef {
            kind: if luggage.is_some() {
                InputKind::Luggage
            } else {
                InputKind::Empty
            },
            digest: luggage,
            base_commit: None,
        },
        env,
        toolchain: Toolchain {
            name: "image".into(),
            channel: None,
            image_alias: text(request, "image"),
        },
        resources: ResourceRequest {
            nano_cpus: number(&resources, "nano_cpus").unwrap_or(0),
            memory_bytes: number(&resources, "memory_bytes").unwrap_or(0),
            disk_bytes: number(request, "disk_bytes"),
            pids: number(request, "pids_limit").and_then(|n| u32::try_from(n).ok()),
            gpus: number(request, "gpus")
                .and_then(|n| u32::try_from(n).ok())
                .unwrap_or(0),
        },
        placement: Placement {
            platform: text(request, "platform").and_then(|p| arch(&p)),
            requires: request
                .get("requires")
                .and_then(Value::as_array)
                .map(|items| {
                    items
                        .iter()
                        .filter_map(|a| a.as_str().map(str::to_string))
                        .collect()
                })
                .unwrap_or_default(),
            pinned_target: None,
            allow_fallback: false,
        },
        limits: Limits {
            queue_timeout_seconds: number(request, "queue_timeout_seconds"),
            execution_timeout_seconds: number(request, "execution_timeout_seconds").unwrap_or(1),
        },
        priority: match text(request, "priority").as_deref() {
            Some("low") => Priority::Low,
            Some("high") => Priority::High,
            _ => Priority::Normal,
        },
        imported_from: Some(format!("{source}/{passenger}")),
    }
}

fn read_json(raw: Option<String>) -> Result<Option<Value>> {
    raw.map(|text| serde_json::from_str(&text))
        .transpose()
        .map_err(Error::from)
}

impl Journal {
    pub fn import_depot(&mut self, depot_journal: &Path, now_ms: u64) -> Result<ImportReport> {
        const NOT_IMPORTED: [&str; 11] = [
            "events",
            "logs",
            "luggage",
            "buses",
            "audit",
            "roster",
            "cooling",
            "cache_keys",
            "cache_key_buses",
            "cache_destroyed",
            "cache_forgotten_buses",
        ];
        const NON_ATTEMPT_STATES: [&str; 2] = ["staging", "queued"];
        let depot = Connection::open_with_flags(
            depot_journal,
            OpenFlags::SQLITE_OPEN_READ_ONLY | OpenFlags::SQLITE_OPEN_NO_MUTEX,
        )?;
        let version: u32 = depot.pragma_query_value(None, "user_version", |r| r.get(0))?;
        if version != DEPOT_BASELINE {
            return Err(Error::State(format!(
                "the import reads Depot journal version {DEPOT_BASELINE} only, this one is {version}"
            )));
        }
        let fleet: String = depot
            .query_row("SELECT value FROM meta WHERE key = 'fleet'", [], |r| {
                r.get(0)
            })
            .optional()?
            .unwrap_or_else(|| "unnamed".into());
        let source = format!("depot:{fleet}");
        let mut report = ImportReport {
            source: source.clone(),
            depot_journal_version: version,
            ..Default::default()
        };
        for table in NOT_IMPORTED {
            let rows: i64 =
                depot.query_row(&format!("SELECT COUNT(*) FROM {table}"), [], |r| r.get(0))?;
            report
                .not_imported_rows
                .insert(table.to_string(), unms(rows));
        }
        let mut statement = depot.prepare(
            "SELECT id, principal, idempotency_key, request, created_ms FROM passengers ORDER BY created_ms, id",
        )?;
        let passengers = statement
            .query_map([], |r| {
                Ok((
                    r.get::<_, String>(0)?,
                    r.get::<_, String>(1)?,
                    r.get::<_, String>(2)?,
                    r.get::<_, String>(3)?,
                    r.get::<_, i64>(4)?,
                ))
            })?
            .collect::<std::result::Result<Vec<_>, _>>()?;
        for (id, principal, key, request, created) in passengers {
            report.passengers_in += 1;
            let seen: Option<String> = self
                .db
                .query_row(
                    "SELECT job_id FROM imports WHERE source = ?1 AND source_id = ?2",
                    [&source, &id],
                    |r| r.get(0),
                )
                .optional()?;
            let trips = Self::depot_trips(&depot, &id)?;
            report.trips_in += u32::try_from(trips.len()).unwrap_or(u32::MAX);
            for trip in &trips {
                *report.trips_by_state.entry(trip.state.clone()).or_default() += 1;
                report.trips_with_report_in += u32::from(trip.report.is_some());
            }
            if seen.is_some() {
                report.already_imported += 1;
                continue;
            }
            let Ok(request) = serde_json::from_str::<Value>(&request) else {
                report
                    .refused
                    .push(format!("passenger {id}: the request does not parse"));
                continue;
            };
            let job = job_from_request(&source, &id, &principal, &key, unms(created), &request);
            if let Err(error) = job.validate() {
                report.refused.push(format!("passenger {id}: {error}"));
                continue;
            }
            let content = Digest::of(id.as_bytes());
            let (attempts_out, receipts_out, downgraded, classes) =
                self.atomically("import", |j| {
                    j.insert_job(&job, content.as_str())?;
                    j.db.execute(
                        "INSERT INTO imports (source, source_id, job_id) VALUES (?1, ?2, ?3)",
                        [&source, &id, &job.job_id.to_string()],
                    )?;
                    let (mut attempts, mut receipts, mut downgraded) = (0u32, 0u32, 0u32);
                    let mut classes = Vec::new();
                    for trip in &trips {
                        if NON_ATTEMPT_STATES.contains(&trip.state.as_str()) {
                            continue;
                        }
                        let (attempt, evidence, cancel, was_downgraded) =
                            Self::attempt_from_trip(&depot, &job, trip, now_ms)?;
                        if let Some(requested) = cancel {
                            j.db.execute(
                            "INSERT OR IGNORE INTO cancels (job_id, requested_ms) VALUES (?1, ?2)",
                            rusqlite::params![job.job_id.to_string(), ms(requested)],
                        )?;
                        }
                        let receipt = Self::build_receipt(
                            &job, &attempt, 1, None, now_ms, cancel, &evidence,
                        )?;
                        j.insert_attempt(&attempt)?;
                        j.insert_receipt(&receipt)?;
                        attempts += 1;
                        receipts += 1;
                        downgraded += u32::from(was_downgraded);
                        classes.push(receipt.outcome.class);
                    }
                    Ok((attempts, receipts, downgraded, classes))
                })?;
            report.jobs_out += 1;
            report.attempts_out += attempts_out;
            report.receipts_out += receipts_out;
            report.downgraded_to_unknown += downgraded;
            for class in classes {
                *report
                    .receipts_by_class
                    .entry(class.as_str().to_string())
                    .or_default() += 1;
            }
        }
        Ok(report)
    }

    fn depot_trips(depot: &Connection, passenger: &str) -> Result<Vec<TripRow>> {
        let mut statement = depot.prepare(
            "SELECT id, number, state, bus_id, created_ms, updated_ms, started_ms, finished_ms, outcome, report
             FROM trips WHERE ticket_id = ?1 ORDER BY number",
        )?;
        let rows = statement
            .query_map([passenger], |r| {
                Ok((
                    r.get::<_, String>(0)?,
                    r.get::<_, u32>(1)?,
                    r.get::<_, String>(2)?,
                    r.get::<_, Option<String>>(3)?,
                    r.get::<_, i64>(4)?,
                    r.get::<_, i64>(5)?,
                    r.get::<_, Option<i64>>(6)?,
                    r.get::<_, Option<i64>>(7)?,
                    r.get::<_, Option<String>>(8)?,
                    r.get::<_, Option<String>>(9)?,
                ))
            })?
            .collect::<std::result::Result<Vec<_>, _>>()?;
        rows.into_iter()
            .map(
                |(
                    id,
                    number,
                    state,
                    bus_id,
                    created,
                    updated,
                    started,
                    finished,
                    outcome,
                    report,
                )| {
                    Ok(TripRow {
                        id,
                        number,
                        state,
                        bus_id,
                        created_ms: unms(created),
                        updated_ms: unms(updated),
                        started_ms: started.map(unms),
                        finished_ms: finished.map(unms),
                        outcome: read_json(outcome)?,
                        report: read_json(report)?,
                    })
                },
            )
            .collect()
    }

    fn attempt_from_trip(
        depot: &Connection,
        job: &Job,
        trip: &TripRow,
        now_ms: u64,
    ) -> Result<(Attempt, Evidence, Option<u64>, bool)> {
        let target = match &trip.bus_id {
            Some(bus) => {
                let known: Option<(String, String)> = depot
                    .query_row(
                        "SELECT hostname, arch FROM buses WHERE id = ?1",
                        [bus],
                        |r| Ok((r.get(0)?, r.get(1)?)),
                    )
                    .optional()?;
                Target {
                    kind: TargetKind::DepotBus,
                    name: known
                        .as_ref()
                        .map_or_else(|| bus.clone(), |(name, _)| name.clone()),
                    arch: known.as_ref().and_then(|(_, a)| arch(a)),
                    id: Some(bus.clone()),
                }
            }
            None => Target {
                kind: TargetKind::Unplaced,
                name: "unplaced".into(),
                arch: None,
                id: None,
            },
        };
        let terminal = matches!(
            trip.state.as_str(),
            "succeeded"
                | "failed"
                | "cancelled"
                | "timed_out"
                | "infrastructure_failed"
                | "unschedulable"
        );
        let structured = trip.outcome.as_ref();
        let report = trip.report.as_ref();
        let kind = structured
            .and_then(|o| text(o, "outcome"))
            .unwrap_or_else(|| {
                if trip.state == "failed" {
                    "command_failed".into()
                } else {
                    trip.state.clone()
                }
            });
        let exit = structured
            .and_then(|o| o.get("command_exit_code"))
            .and_then(Value::as_i64)
            .and_then(|c| i32::try_from(c).ok());
        let signal = report
            .and_then(|r| r.get("signal"))
            .and_then(Value::as_i64)
            .and_then(|c| i32::try_from(c).ok());
        let classified = if terminal {
            classify_depot_outcome(&kind)
        } else {
            crate::classify::Classification::unknown(UnknownReason::ImportedUnknown)
        };
        let mut outcome = Outcome {
            class: classified.class,
            unknown_reason: classified.unknown_reason,
            end_evidence: if terminal && classified.class != OutcomeClass::Unknown {
                EndEvidence::ImportedRecord
            } else {
                EndEvidence::None
            },
            command_exit_code: exit,
            signal,
            raw_exit: None,
            oom: match structured.and_then(|o| text(o, "oom")).as_deref() {
                Some("suspected") => OomEvidence::Suspected,
                Some("proven") => OomEvidence::Proven,
                _ => OomEvidence::None,
            },
            error_code: structured.and_then(|o| text(o, "error_code")),
            message: structured.and_then(|o| text(o, "message")),
        };
        if outcome.class == OutcomeClass::Rejected {
            outcome.command_exit_code = None;
            outcome.signal = None;
        }
        let mut files = Vec::new();
        let mut statement = depot
            .prepare("SELECT name, size, sha256 FROM parcels WHERE trip_id = ?1 ORDER BY name")?;
        for row in statement.query_map([&trip.id], |r| {
            Ok((
                r.get::<_, String>(0)?,
                r.get::<_, i64>(1)?,
                r.get::<_, String>(2)?,
            ))
        })? {
            let (name, size, hex) = row?;
            if let Some(digest) = sha256(&hex) {
                files.push(Artifact {
                    name,
                    size: unms(size),
                    digest,
                });
            }
        }
        let missing = report
            .and_then(|r| r.get("missing_parcels"))
            .and_then(Value::as_array)
            .map(|items| {
                items
                    .iter()
                    .filter_map(|m| m.as_str().map(str::to_string))
                    .collect()
            })
            .unwrap_or_default();
        let mut evidence = Evidence {
            started_ms: trip.started_ms,
            ended_ms: trip.finished_ms,
            outcome,
            usage: Usage {
                peak_memory_bytes: report.and_then(|r| number(r, "peak_memory_bytes")),
                cpu_usec: report.and_then(|r| number(r, "cpu_usec")),
            },
            artifacts: Artifacts {
                files,
                missing,
                left_out: Vec::new(),
                write_back: Default::default(),
            },
            logs: Vec::new(),
        };
        let launched = trip.started_ms.is_some();
        let mut downgraded = false;
        if evidence.validate(target.kind, launched).is_err() {
            let mut unknown = Outcome::unknown(UnknownReason::ImportedUnknown);
            unknown.message = Some(format!(
                "depot state {} did not satisfy the receipt rules",
                trip.state
            ));
            evidence.outcome = unknown;
            downgraded = true;
        }
        let held = evidence.outcome.class == OutcomeClass::Unknown;
        let cancel = (trip.state == "cancel_requested").then_some(trip.updated_ms);
        let attempt = Attempt {
            schema_version: SchemaVersion::CURRENT,
            attempt_id: Uuid::now_v7(),
            job_id: job.job_id,
            number: trip.number,
            phase: AttemptPhase::Closed,
            intent: DispatchIntent {
                recorded_ms: trip.created_ms,
                target,
                reservation_id: None,
                host_limit: None,
            },
            launch: trip.started_ms.map(|launched_ms| LaunchFacts {
                launched_ms,
                handle: None,
                image_digest: None,
                applied_limits: None,
            }),
            closed_ms: Some(trip.finished_ms.unwrap_or(now_ms)),
            held,
        };
        Ok((attempt, evidence, cancel, downgraded))
    }
}
