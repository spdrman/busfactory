use std::collections::BTreeMap;
use std::path::Path;
use std::time::Duration;

use rusqlite::{params, Connection, OptionalExtension, Params, TransactionBehavior};
use uuid::Uuid;

use crate::canon::{body_digest, canonical_json, read_record, verify_receipt};
use crate::error::{Error, Result};
use crate::schema::{
    Attempt, AttemptPhase, DispatchIntent, Evidence, Job, JobPhase, JobStatus, LaunchFacts,
    Outcome, OutcomeClass, Receipt, SchemaVersion, Tally, Timings, UnknownReason,
};

pub fn ms(value: u64) -> i64 {
    i64::try_from(value).unwrap_or(i64::MAX)
}

pub fn unms(value: i64) -> u64 {
    u64::try_from(value).unwrap_or(0)
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Submitted {
    pub job_id: Uuid,
    pub created: bool,
}

pub struct Journal {
    pub(crate) db: Connection,
    #[allow(clippy::type_complexity)]
    hook: Option<Box<dyn Fn(&str) + Send>>,
    op: &'static str,
}

impl Journal {
    pub fn open(path: &Path) -> Result<Self> {
        const BASELINE_VERSION: u32 = 1;
        const BASELINE: &str = "
    CREATE TABLE schema_meta (key TEXT PRIMARY KEY, value TEXT NOT NULL);
    CREATE TABLE jobs (
        job_id TEXT PRIMARY KEY,
        principal TEXT NOT NULL,
        idempotency_key TEXT NOT NULL,
        content_digest TEXT NOT NULL,
        submitted_ms INTEGER NOT NULL,
        schema_version TEXT NOT NULL,
        body TEXT NOT NULL,
        UNIQUE (principal, idempotency_key)
    );
    CREATE TABLE attempts (
        attempt_id TEXT PRIMARY KEY,
        job_id TEXT NOT NULL REFERENCES jobs (job_id),
        number INTEGER NOT NULL CHECK (number >= 1),
        phase TEXT NOT NULL CHECK (phase IN ('intent_written', 'launch_confirmed', 'closed')),
        intent TEXT NOT NULL CHECK (length(intent) > 2),
        intent_ms INTEGER NOT NULL,
        launch TEXT,
        closed_ms INTEGER,
        held INTEGER NOT NULL DEFAULT 0 CHECK (held IN (0, 1)),
        schema_version TEXT NOT NULL,
        UNIQUE (job_id, number),
        CHECK (phase != 'launch_confirmed' OR launch IS NOT NULL),
        CHECK (phase != 'closed' OR closed_ms IS NOT NULL),
        CHECK (held = 0 OR phase = 'closed')
    );
    CREATE UNIQUE INDEX attempts_one_unsettled ON attempts (job_id) WHERE phase != 'closed' OR held = 1;
    CREATE TABLE receipts (
        attempt_id TEXT NOT NULL REFERENCES attempts (attempt_id),
        revision INTEGER NOT NULL CHECK (revision >= 1),
        class TEXT NOT NULL,
        digest TEXT NOT NULL,
        created_ms INTEGER NOT NULL,
        body TEXT NOT NULL,
        PRIMARY KEY (attempt_id, revision)
    );
    CREATE TABLE cancels (
        job_id TEXT PRIMARY KEY REFERENCES jobs (job_id),
        requested_ms INTEGER NOT NULL
    );
    CREATE TABLE imports (
        source TEXT NOT NULL,
        source_id TEXT NOT NULL,
        job_id TEXT NOT NULL REFERENCES jobs (job_id),
        PRIMARY KEY (source, source_id)
    );
";
        const MIGRATIONS: &[&str] = &[];
        let mut db = Connection::open(path)?;
        db.busy_timeout(Duration::from_secs(5))?;
        let current = BASELINE_VERSION + u32::try_from(MIGRATIONS.len()).unwrap_or(u32::MAX);
        let mut done: u32 = db.pragma_query_value(None, "user_version", |r| r.get(0))?;
        if done > current {
            return Err(Error::State(format!(
                "{} was written by a newer build, journal version {done}",
                path.display()
            )));
        }
        let mut waited = 0;
        while let Err(e) = db.pragma_update(None, "journal_mode", "WAL") {
            let busy = matches!(&e, rusqlite::Error::SqliteFailure(f, _) if f.code == rusqlite::ErrorCode::DatabaseBusy);
            if !busy || waited >= 500 {
                return Err(e.into());
            }
            waited += 1;
            std::thread::sleep(Duration::from_millis(10));
        }
        db.pragma_update(None, "synchronous", "FULL")?;
        db.pragma_update(None, "foreign_keys", true)?;
        if done == 0 {
            let tx = db.transaction_with_behavior(TransactionBehavior::Immediate)?;
            done = tx.pragma_query_value(None, "user_version", |r| r.get(0))?;
            if done == 0 {
                tx.execute_batch(BASELINE)?;
                tx.execute(
                    "INSERT INTO schema_meta (key, value) VALUES ('record_schema', ?1)",
                    [String::from(SchemaVersion::CURRENT)],
                )?;
                tx.pragma_update(None, "user_version", BASELINE_VERSION)?;
                done = BASELINE_VERSION;
            }
            tx.commit()?;
        }
        let applied = usize::try_from(done - BASELINE_VERSION).unwrap_or(usize::MAX);
        for (version, sql) in (BASELINE_VERSION + 1..).zip(MIGRATIONS).skip(applied) {
            let tx = db.transaction()?;
            tx.execute_batch(sql)?;
            tx.pragma_update(None, "user_version", version)?;
            tx.commit()?;
        }
        Ok(Self {
            db,
            hook: None,
            op: "",
        })
    }

    pub fn with_kill_hook(mut self, hook: impl Fn(&str) + Send + 'static) -> Self {
        self.hook = Some(Box::new(hook));
        self
    }

    fn point(&self, step: &str) {
        if let Some(hook) = &self.hook {
            hook(&format!("{}:{step}", self.op));
        }
    }

    pub(crate) fn atomically<T>(
        &mut self,
        op: &'static str,
        body: impl FnOnce(&mut Self) -> Result<T>,
    ) -> Result<T> {
        self.op = op;
        self.point("begin");
        self.db.execute_batch("BEGIN IMMEDIATE")?;
        let done = body(self).and_then(|value| {
            self.point("before_commit");
            self.db.execute_batch("COMMIT")?;
            Ok(value)
        });
        if done.is_err() {
            let _ = self.db.execute_batch("ROLLBACK");
        } else {
            self.point("after_commit");
        }
        done
    }

    pub(crate) fn insert_job(&self, job: &Job, content_digest: &str) -> Result<()> {
        self.db.execute(
            "INSERT INTO jobs (job_id, principal, idempotency_key, content_digest, submitted_ms, schema_version, body)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)",
            params![
                job.job_id.to_string(),
                job.principal.name,
                job.idempotency_key,
                content_digest,
                ms(job.submitted_ms),
                String::from(job.schema_version),
                canonical_json(&serde_json::to_value(job)?)?
            ],
        )?;
        Ok(())
    }

    pub(crate) fn insert_attempt(&self, attempt: &Attempt) -> Result<()> {
        self.db.execute(
            "INSERT INTO attempts (attempt_id, job_id, number, phase, intent, intent_ms, launch, closed_ms, held, schema_version)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10)",
            params![
                attempt.attempt_id.to_string(),
                attempt.job_id.to_string(),
                attempt.number,
                attempt.phase.as_str(),
                canonical_json(&serde_json::to_value(&attempt.intent)?)?,
                ms(attempt.intent.recorded_ms),
                attempt
                    .launch
                    .as_ref()
                    .map(|launch| -> Result<String> { canonical_json(&serde_json::to_value(launch)?) })
                    .transpose()?,
                attempt.closed_ms.map(ms),
                attempt.held,
                String::from(attempt.schema_version)
            ],
        )?;
        Ok(())
    }

    pub(crate) fn insert_receipt(&self, receipt: &Receipt) -> Result<()> {
        let digest = receipt
            .digest
            .as_ref()
            .ok_or_else(|| Error::Invalid("a stored receipt is sealed".into()))?;
        self.db.execute(
            "INSERT INTO receipts (attempt_id, revision, class, digest, created_ms, body)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
            params![
                receipt.attempt_id.to_string(),
                receipt.revision,
                receipt.outcome.class.as_str(),
                digest.as_str(),
                ms(receipt.created_ms),
                canonical_json(&serde_json::to_value(receipt)?)?
            ],
        )?;
        Ok(())
    }

    pub(crate) fn build_receipt(
        job: &Job,
        attempt: &Attempt,
        revision: u32,
        previous: Option<&Receipt>,
        created_ms: u64,
        cancel_requested_ms: Option<u64>,
        evidence: &Evidence,
    ) -> Result<Receipt> {
        let mut receipt = Receipt {
            schema_version: SchemaVersion::CURRENT,
            job_id: job.job_id,
            attempt_id: attempt.attempt_id,
            revision,
            previous_digest: previous.and_then(|p| p.digest.clone()),
            created_ms,
            target: attempt.intent.target.clone(),
            launch: attempt.launch.clone(),
            timings: Timings {
                submitted_ms: job.submitted_ms,
                intent_ms: attempt.intent.recorded_ms,
                launched_ms: attempt.launch.as_ref().map(|launch| launch.launched_ms),
                started_ms: evidence.started_ms,
                ended_ms: evidence.ended_ms,
                cancel_requested_ms,
            },
            outcome: evidence.outcome.clone(),
            usage: evidence.usage.clone(),
            artifacts: evidence.artifacts.clone(),
            logs: evidence.logs.clone(),
            digest: None,
            signature: None,
        };
        receipt.digest = Some(body_digest(&serde_json::to_value(&receipt)?)?);
        Ok(receipt)
    }

    pub fn submit(&mut self, job: &Job) -> Result<Submitted> {
        job.validate()?;
        let mut content = serde_json::to_value(job)?;
        if let Some(object) = content.as_object_mut() {
            object.remove("job_id");
            object.remove("submitted_ms");
        }
        let content = crate::schema::Digest::of(canonical_json(&content)?.as_bytes());
        self.atomically("submit", |j| {
            let existing: Option<(String, String)> = j
                .db
                .query_row(
                    "SELECT job_id, content_digest FROM jobs WHERE principal = ?1 AND idempotency_key = ?2",
                    params![job.principal.name, job.idempotency_key],
                    |r| Ok((r.get(0)?, r.get(1)?)),
                )
                .optional()?;
            if let Some((id, digest)) = existing {
                return if digest == content.as_str() {
                    Ok(Submitted {
                        job_id: id.parse()?,
                        created: false,
                    })
                } else {
                    Err(Error::Conflict(format!(
                        "idempotency key {:?} of {:?} was used with different content",
                        job.idempotency_key, job.principal.name
                    )))
                };
            }
            j.insert_job(job, content.as_str())?;
            j.point("after_insert");
            Ok(Submitted {
                job_id: job.job_id,
                created: true,
            })
        })
    }

    pub fn job(&self, job_id: Uuid) -> Result<Option<Job>> {
        self.db
            .query_row(
                "SELECT body FROM jobs WHERE job_id = ?1",
                [job_id.to_string()],
                |r| r.get::<_, String>(0),
            )
            .optional()?
            .map(|body| read_record(&body))
            .transpose()
    }

    fn attempts_where(&self, clause: &str, args: impl Params) -> Result<Vec<Attempt>> {
        let sql = format!(
            "SELECT attempt_id, job_id, number, phase, intent, launch, closed_ms, held, schema_version
             FROM attempts WHERE {clause} ORDER BY job_id, number"
        );
        let mut statement = self.db.prepare(&sql)?;
        let rows = statement.query_map(args, |r| {
            Ok((
                r.get::<_, String>(0)?,
                r.get::<_, String>(1)?,
                r.get::<_, u32>(2)?,
                r.get::<_, String>(3)?,
                r.get::<_, String>(4)?,
                r.get::<_, Option<String>>(5)?,
                r.get::<_, Option<i64>>(6)?,
                r.get::<_, bool>(7)?,
                r.get::<_, String>(8)?,
            ))
        })?;
        rows.map(|row| -> Result<Attempt> {
            let (id, job, number, phase, intent, launch, closed, held, version) = row?;
            let schema_version = SchemaVersion::try_from(version).map_err(Error::Invalid)?;
            schema_version.check_readable()?;
            Ok(Attempt {
                schema_version,
                attempt_id: id.parse()?,
                job_id: job.parse()?,
                number,
                phase: AttemptPhase::parse(&phase)
                    .ok_or_else(|| Error::Invalid(format!("unknown attempt phase {phase:?}")))?,
                intent: serde_json::from_str(&intent)?,
                launch: launch.map(|text| serde_json::from_str(&text)).transpose()?,
                closed_ms: closed.map(unms),
                held,
            })
        })
        .collect()
    }

    pub fn attempts(&self, job_id: Uuid) -> Result<Vec<Attempt>> {
        self.attempts_where("job_id = ?1", params![job_id.to_string()])
    }

    pub fn attempt(&self, attempt_id: Uuid) -> Result<Attempt> {
        self.attempts_where("attempt_id = ?1", params![attempt_id.to_string()])?
            .into_iter()
            .next()
            .ok_or_else(|| Error::NotFound(format!("attempt {attempt_id}")))
    }

    pub fn receipts(&self, attempt_id: Uuid) -> Result<Vec<Receipt>> {
        let mut statement = self
            .db
            .prepare("SELECT body FROM receipts WHERE attempt_id = ?1 ORDER BY revision")?;
        let bodies = statement
            .query_map([attempt_id.to_string()], |r| r.get::<_, String>(0))?
            .collect::<std::result::Result<Vec<_>, _>>()?;
        bodies.iter().map(|body| verify_receipt(body)).collect()
    }

    pub fn cancel_requested_ms(&self, job_id: Uuid) -> Result<Option<u64>> {
        Ok(self
            .db
            .query_row(
                "SELECT requested_ms FROM cancels WHERE job_id = ?1",
                [job_id.to_string()],
                |r| r.get::<_, i64>(0),
            )
            .optional()?
            .map(unms))
    }

    pub fn record_intent(
        &mut self,
        job_id: Uuid,
        attempt_id: Uuid,
        intent: &DispatchIntent,
    ) -> Result<Attempt> {
        intent.validate()?;
        self.atomically("intent", |j| {
            let job = j
                .job(job_id)?
                .ok_or_else(|| Error::NotFound(format!("job {job_id}")))?;
            if job.imported_from.is_some() {
                return Err(Error::State(
                    "an imported job is a record, never work to dispatch".into(),
                ));
            }
            if j.cancel_requested_ms(job_id)?.is_some() {
                return Err(Error::State(
                    "cancellation was requested for this job".into(),
                ));
            }
            let earlier = j.attempts(job_id)?;
            if earlier
                .iter()
                .any(|a| a.phase != AttemptPhase::Closed || a.held)
            {
                return Err(Error::State(
                    "the job has an attempt whose end is not proven, so no other attempt may start"
                        .into(),
                ));
            }
            let attempt = Attempt {
                schema_version: SchemaVersion::CURRENT,
                attempt_id,
                job_id,
                number: u32::try_from(earlier.len() + 1).unwrap_or(u32::MAX),
                phase: AttemptPhase::IntentWritten,
                intent: intent.clone(),
                launch: None,
                closed_ms: None,
                held: false,
            };
            j.insert_attempt(&attempt)?;
            j.point("after_insert");
            Ok(attempt)
        })
    }

    pub fn confirm_launch(&mut self, attempt_id: Uuid, launch: &LaunchFacts) -> Result<Attempt> {
        self.atomically("launch", |j| {
            let mut attempt = j.attempt(attempt_id)?;
            if attempt.phase != AttemptPhase::IntentWritten {
                return Err(Error::State(format!(
                    "attempt {attempt_id} is {}, a launch is confirmed once",
                    attempt.phase.as_str()
                )));
            }
            j.db.execute(
                "UPDATE attempts SET phase = 'launch_confirmed', launch = ?1 WHERE attempt_id = ?2",
                params![
                    canonical_json(&serde_json::to_value(launch)?)?,
                    attempt_id.to_string()
                ],
            )?;
            j.point("after_update");
            attempt.phase = AttemptPhase::LaunchConfirmed;
            attempt.launch = Some(launch.clone());
            Ok(attempt)
        })
    }

    pub fn request_cancel(&mut self, job_id: Uuid, now_ms: u64) -> Result<bool> {
        self.atomically("cancel", |j| {
            if j.job(job_id)?.is_none() {
                return Err(Error::NotFound(format!("job {job_id}")));
            }
            let changed = j.db.execute(
                "INSERT OR IGNORE INTO cancels (job_id, requested_ms) VALUES (?1, ?2)",
                params![job_id.to_string(), ms(now_ms)],
            )?;
            j.point("after_insert");
            Ok(changed == 1)
        })
    }

    pub fn close(&mut self, attempt_id: Uuid, now_ms: u64, evidence: &Evidence) -> Result<Receipt> {
        self.atomically("close", |j| {
            let attempt = j.attempt(attempt_id)?;
            if attempt.phase == AttemptPhase::Closed {
                return Err(Error::State(format!("attempt {attempt_id} is already closed")));
            }
            let launched = attempt.phase == AttemptPhase::LaunchConfirmed;
            evidence.validate(attempt.intent.target.kind, launched)?;
            if !launched
                && !matches!(
                    evidence.outcome.class,
                    OutcomeClass::Rejected
                        | OutcomeClass::InfrastructureFailed
                        | OutcomeClass::Cancelled
                        | OutcomeClass::Unknown
                )
            {
                return Err(Error::State(format!(
                    "attempt {attempt_id} never confirmed a launch, so it cannot end as {}",
                    evidence.outcome.class.as_str()
                )));
            }
            let job = j
                .job(attempt.job_id)?
                .ok_or_else(|| Error::NotFound(format!("job {}", attempt.job_id)))?;
            let cancel = j.cancel_requested_ms(attempt.job_id)?;
            let receipt = Self::build_receipt(&job, &attempt, 1, None, now_ms, cancel, evidence)?;
            j.insert_receipt(&receipt)?;
            j.point("after_receipt");
            j.db.execute(
                "UPDATE attempts SET phase = 'closed', closed_ms = ?1, held = ?2 WHERE attempt_id = ?3",
                params![
                    ms(now_ms),
                    evidence.outcome.class == OutcomeClass::Unknown,
                    attempt_id.to_string()
                ],
            )?;
            j.point("after_update");
            Ok(receipt)
        })
    }

    pub fn recover(&mut self, now_ms: u64) -> Result<Vec<Uuid>> {
        self.atomically("recover", |j| {
            let mut held = Vec::new();
            for attempt in j.attempts_where("phase != 'closed'", params![])? {
                let job = j
                    .job(attempt.job_id)?
                    .ok_or_else(|| Error::NotFound(format!("job {}", attempt.job_id)))?;
                let cancel = j.cancel_requested_ms(attempt.job_id)?;
                let evidence = Evidence {
                    started_ms: None,
                    ended_ms: None,
                    outcome: Outcome::unknown(UnknownReason::CrashRecovery),
                    usage: Default::default(),
                    artifacts: Default::default(),
                    logs: Vec::new(),
                };
                let receipt = Self::build_receipt(&job, &attempt, 1, None, now_ms, cancel, &evidence)?;
                j.insert_receipt(&receipt)?;
                j.point("after_receipt");
                j.db.execute(
                    "UPDATE attempts SET phase = 'closed', closed_ms = ?1, held = 1 WHERE attempt_id = ?2",
                    params![ms(now_ms), attempt.attempt_id.to_string()],
                )?;
                j.point("after_update");
                held.push(attempt.attempt_id);
            }
            Ok(held)
        })
    }

    pub fn resolve(
        &mut self,
        attempt_id: Uuid,
        now_ms: u64,
        evidence: &Evidence,
    ) -> Result<Receipt> {
        self.atomically("resolve", |j| {
            let attempt = j.attempt(attempt_id)?;
            if attempt.phase != AttemptPhase::Closed || !attempt.held {
                return Err(Error::State(format!(
                    "attempt {attempt_id} is not held with an unknown outcome"
                )));
            }
            if evidence.outcome.class == OutcomeClass::Unknown {
                return Err(Error::State(
                    "a resolution concludes the outcome, it does not repeat unknown".into(),
                ));
            }
            evidence.validate(attempt.intent.target.kind, true)?;
            let job = j
                .job(attempt.job_id)?
                .ok_or_else(|| Error::NotFound(format!("job {}", attempt.job_id)))?;
            let cancel = j.cancel_requested_ms(attempt.job_id)?;
            let latest = j.receipts(attempt_id)?.pop().ok_or_else(|| {
                Error::Invalid(format!("held attempt {attempt_id} has no receipt"))
            })?;
            let receipt = Self::build_receipt(
                &job,
                &attempt,
                latest.revision + 1,
                Some(&latest),
                now_ms,
                cancel,
                evidence,
            )?;
            j.insert_receipt(&receipt)?;
            j.point("after_receipt");
            j.db.execute(
                "UPDATE attempts SET held = 0 WHERE attempt_id = ?1",
                [attempt_id.to_string()],
            )?;
            j.point("after_update");
            Ok(receipt)
        })
    }

    pub fn hold(&mut self, attempt_id: Uuid, now_ms: u64, evidence: &Evidence) -> Result<Receipt> {
        self.atomically("hold", |j| {
            let attempt = j.attempt(attempt_id)?;
            if attempt.phase != AttemptPhase::Closed || attempt.held {
                return Err(Error::State(format!(
                    "attempt {attempt_id} is not closed with a settled outcome"
                )));
            }
            if evidence.outcome.class != OutcomeClass::Unknown {
                return Err(Error::State("a hold records an unknown outcome".into()));
            }
            evidence.validate(attempt.intent.target.kind, true)?;
            let job = j
                .job(attempt.job_id)?
                .ok_or_else(|| Error::NotFound(format!("job {}", attempt.job_id)))?;
            let cancel = j.cancel_requested_ms(attempt.job_id)?;
            let latest = j.receipts(attempt_id)?.pop().ok_or_else(|| {
                Error::Invalid(format!("settled attempt {attempt_id} has no receipt"))
            })?;
            let receipt = Self::build_receipt(
                &job,
                &attempt,
                latest.revision + 1,
                Some(&latest),
                now_ms,
                cancel,
                evidence,
            )?;
            j.insert_receipt(&receipt)?;
            j.point("after_receipt");
            j.db.execute(
                "UPDATE attempts SET held = 1 WHERE attempt_id = ?1",
                [attempt_id.to_string()],
            )?;
            j.point("after_update");
            Ok(receipt)
        })
    }

    pub fn status(&self, job_id: Uuid) -> Result<JobStatus> {
        let cancel_requested_ms = self.cancel_requested_ms(job_id)?;
        let Some(latest) = self.attempts(job_id)?.pop() else {
            return Ok(JobStatus {
                phase: JobPhase::Queued,
                last_class: None,
                cancel_requested_ms,
            });
        };
        let last_class = self
            .receipts(latest.attempt_id)?
            .pop()
            .map(|r| r.outcome.class);
        let phase = match (latest.phase, latest.held) {
            (AttemptPhase::IntentWritten, _) => JobPhase::Dispatching,
            (AttemptPhase::LaunchConfirmed, _) => JobPhase::Running,
            (AttemptPhase::Closed, true) => JobPhase::Held,
            (AttemptPhase::Closed, false) => JobPhase::Settled,
        };
        Ok(JobStatus {
            phase,
            last_class,
            cancel_requested_ms,
        })
    }

    pub fn held_jobs(&self) -> Result<Vec<Uuid>> {
        let mut statement = self.db.prepare(
            "SELECT DISTINCT job_id FROM attempts WHERE phase = 'closed' AND held = 1 ORDER BY job_id",
        )?;
        let ids = statement
            .query_map([], |r| r.get::<_, String>(0))?
            .collect::<std::result::Result<Vec<_>, _>>()?;
        ids.iter().map(|id| Ok(id.parse()?)).collect()
    }

    pub fn jobs(&self) -> Result<Vec<Uuid>> {
        let mut statement = self
            .db
            .prepare("SELECT job_id FROM jobs ORDER BY submitted_ms DESC, rowid DESC")?;
        let ids = statement
            .query_map([], |r| r.get::<_, String>(0))?
            .collect::<std::result::Result<Vec<_>, _>>()?;
        ids.iter().map(|id| Ok(id.parse()?)).collect()
    }

    pub fn tally(&self) -> Result<Tally> {
        let count =
            |sql: &str| -> Result<u32> { Ok(self.db.query_row(sql, [], |r| r.get::<_, u32>(0))?) };
        let mut by_class = BTreeMap::new();
        let mut statement = self.db.prepare(
            "SELECT r.class, COUNT(*) FROM receipts r
             WHERE r.revision = (SELECT MAX(x.revision) FROM receipts x WHERE x.attempt_id = r.attempt_id)
             GROUP BY r.class",
        )?;
        for row in statement.query_map([], |r| Ok((r.get::<_, String>(0)?, r.get::<_, u32>(1)?)))? {
            let (class, n) = row?;
            by_class.insert(class, n);
        }
        Ok(Tally {
            jobs: count("SELECT COUNT(*) FROM jobs")?,
            attempts: count("SELECT COUNT(*) FROM attempts")?,
            receipts: count("SELECT COUNT(*) FROM receipts")?,
            held: count("SELECT COUNT(*) FROM attempts WHERE held = 1")?,
            by_class,
        })
    }

    pub fn check(&self) -> Result<Vec<String>> {
        let mut bad = Vec::new();
        let rules = [
            (
                "attempt without a dispatch intent",
                "SELECT attempt_id FROM attempts WHERE intent IS NULL OR intent = '' OR intent_ms IS NULL",
            ),
            (
                "attempt without its job",
                "SELECT a.attempt_id FROM attempts a LEFT JOIN jobs j ON j.job_id = a.job_id WHERE j.job_id IS NULL",
            ),
            (
                "receipt without its attempt",
                "SELECT r.attempt_id FROM receipts r LEFT JOIN attempts a ON a.attempt_id = r.attempt_id WHERE a.attempt_id IS NULL",
            ),
            (
                "closed attempt without a receipt",
                "SELECT attempt_id FROM attempts WHERE phase = 'closed' AND attempt_id NOT IN (SELECT attempt_id FROM receipts)",
            ),
            (
                "receipt for an attempt that is not closed",
                "SELECT attempt_id FROM attempts WHERE phase != 'closed' AND attempt_id IN (SELECT attempt_id FROM receipts)",
            ),
            (
                "held flag disagrees with the latest receipt",
                "SELECT a.attempt_id FROM attempts a WHERE a.phase = 'closed' AND a.held != (
                     SELECT CASE r.class WHEN 'unknown' THEN 1 ELSE 0 END FROM receipts r
                     WHERE r.attempt_id = a.attempt_id ORDER BY r.revision DESC LIMIT 1)",
            ),
            (
                "more than one unsettled attempt",
                "SELECT job_id FROM attempts WHERE phase != 'closed' OR held = 1 GROUP BY job_id HAVING COUNT(*) > 1",
            ),
            (
                "attempt numbers have a gap",
                "SELECT job_id FROM attempts GROUP BY job_id HAVING MAX(number) != COUNT(*)",
            ),
            (
                "receipt revisions have a gap",
                "SELECT attempt_id FROM receipts GROUP BY attempt_id HAVING MAX(revision) != COUNT(*)",
            ),
        ];
        for (what, sql) in rules {
            let mut statement = self.db.prepare(sql)?;
            let ids = statement
                .query_map([], |r| r.get::<_, String>(0))?
                .collect::<std::result::Result<Vec<_>, _>>()?;
            bad.extend(ids.into_iter().map(|id| format!("{what}: {id}")));
        }
        let mut statement = self.db.prepare("SELECT job_id, body FROM jobs")?;
        let jobs = statement
            .query_map([], |r| Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?)))?
            .collect::<std::result::Result<Vec<_>, _>>()?;
        for (id, body) in jobs {
            if let Err(error) = read_record::<Job>(&body) {
                bad.push(format!("job {id} does not read: {error}"));
            }
        }
        let mut statement = self.db.prepare("SELECT attempt_id FROM attempts")?;
        let attempts = statement
            .query_map([], |r| r.get::<_, String>(0))?
            .collect::<std::result::Result<Vec<_>, _>>()?;
        for id in attempts {
            let attempt: Uuid = id.parse()?;
            if let Err(error) = self.attempt(attempt) {
                bad.push(format!("attempt {id} does not read: {error}"));
            }
            let mut statement = self.db.prepare(
                "SELECT body, digest FROM receipts WHERE attempt_id = ?1 ORDER BY revision",
            )?;
            let rows = statement
                .query_map([&id], |r| {
                    Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?))
                })?
                .collect::<std::result::Result<Vec<_>, _>>()?;
            let mut previous: Option<String> = None;
            for (body, stored_digest) in rows {
                match verify_receipt(&body) {
                    Ok(receipt) => {
                        let digest = receipt.digest.as_ref().map(|d| d.as_str().to_string());
                        if digest.as_deref() != Some(stored_digest.as_str()) {
                            bad.push(format!(
                                "receipt of {id} revision {}: digest column differs from the body",
                                receipt.revision
                            ));
                        }
                        if receipt
                            .previous_digest
                            .as_ref()
                            .map(|d| d.as_str().to_string())
                            != previous
                        {
                            bad.push(format!("receipt of {id} revision {}: the chain to the previous revision is broken", receipt.revision));
                        }
                        previous = digest;
                    }
                    Err(error) => bad.push(format!("receipt of {id} does not verify: {error}")),
                }
            }
        }
        Ok(bad)
    }
}
