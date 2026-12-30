use std::fs::{self, OpenOptions};
use std::io::Read;
use std::os::unix::fs::DirBuilderExt;
use std::os::unix::process::CommandExt;
use std::path::{Component, Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::thread::sleep;
use std::time::{Duration, Instant};

use busfactory_rigyard_admission::model::{Admitted, Tick};
use busfactory_rigyard_admission::Ledger;
use busfactory_rigyard_journal::schema::{
    Artifacts, Digest, DispatchIntent, Evidence, Job, Outcome, Target, TargetKind, UnknownReason,
    Usage,
};
use busfactory_rigyard_trust::policy::Policy;
use busfactory_rigyard_trust::redact::{credential_name, Redactor};
use busfactory_rigyard_trust::stage::{self, Staged};
use busfactory_rigyard_trust::writeback::{self, Applied};
use sha2::{Digest as _, Sha256};
use uuid::Uuid;

use crate::lifecycle::State;
use crate::now_ms;
use crate::store::{Error as StoreError, Refusal, StartTicket, Store};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Unsupported {
    RigUnknown,
    RigDisabled,
    RigHosted,
    RigNotReserved,
    ReservationMissing,
    FallbackAllowed,
    NotTrusted,
    TtyRequired,
    PortForward,
    Snapshot,
    SecretEnv,
    SecretCommand,
    ReservedEnv,
    CwdEscapes,
    BinaryMissing,
    PinMismatch,
    VersionMismatch,
    RigMismatch,
    StagingRefused,
}

impl Unsupported {
    pub const ALL: [Self; 19] = [
        Self::RigUnknown,
        Self::RigDisabled,
        Self::RigHosted,
        Self::RigNotReserved,
        Self::ReservationMissing,
        Self::FallbackAllowed,
        Self::NotTrusted,
        Self::TtyRequired,
        Self::PortForward,
        Self::Snapshot,
        Self::SecretEnv,
        Self::SecretCommand,
        Self::ReservedEnv,
        Self::CwdEscapes,
        Self::BinaryMissing,
        Self::PinMismatch,
        Self::VersionMismatch,
        Self::RigMismatch,
        Self::StagingRefused,
    ];

    pub fn name(self) -> &'static str {
        match self {
            Self::RigUnknown => "rig_unknown",
            Self::RigDisabled => "rig_disabled",
            Self::RigHosted => "rig_hosted",
            Self::RigNotReserved => "rig_not_reserved",
            Self::ReservationMissing => "reservation_missing",
            Self::FallbackAllowed => "fallback_allowed",
            Self::NotTrusted => "not_trusted",
            Self::TtyRequired => "tty_required",
            Self::PortForward => "port_forward",
            Self::Snapshot => "snapshot",
            Self::SecretEnv => "secret_env",
            Self::SecretCommand => "secret_command",
            Self::ReservedEnv => "reserved_env",
            Self::CwdEscapes => "cwd_escapes",
            Self::BinaryMissing => "binary_missing",
            Self::PinMismatch => "pin_mismatch",
            Self::VersionMismatch => "version_mismatch",
            Self::RigMismatch => "rig_mismatch",
            Self::StagingRefused => "staging_refused",
        }
    }

    pub fn reason(self) -> &'static str {
        match self {
            Self::RigUnknown => "the rig is not one this adapter was set up for",
            Self::RigDisabled => "the enable flag of this rig is off, so jobs wait or run locally",
            Self::RigHosted => "hosted providers are not enabled, they spend money",
            Self::RigNotReserved => {
                "the rig is not an alias of the host the ledger reserved for this job"
            }
            Self::ReservationMissing => {
                "the reservation is not an open one in the ledger, so no capacity is proven"
            }
            Self::FallbackAllowed => {
                "the job allows fallback, and a quiet local run is never wanted"
            }
            Self::NotTrusted => {
                "the job carries no project and rig trust, so it did not pass the gate"
            }
            Self::TtyRequired => "a tty merges stdout and stderr, so the stream proof is lost",
            Self::PortForward => "a forward keeps a listener on the client after the run",
            Self::Snapshot => "snapshot semantics of the rig are not proven",
            Self::SecretEnv => {
                "the environment entry is a credential, inherited, redacted or secret shaped"
            }
            Self::SecretCommand => "the command line or the directory holds a secret shaped value",
            Self::ReservedEnv => {
                "the name belongs to the adapter or cannot be carried as NAME=VALUE"
            }
            Self::CwdEscapes => "the working directory must be a plain path inside the workspace",
            Self::BinaryMissing => "the pinned Offrig binary cannot be read",
            Self::PinMismatch => "the Offrig binary is not the one with the pinned checksum",
            Self::VersionMismatch => "the Offrig binary does not report the pinned version",
            Self::RigMismatch => "the rig is not the rig in the persisted intent of the attempt",
            Self::StagingRefused => {
                "the worktree holds something that cannot be handed to the rig, a secret shaped value, a link that leaves it, or a required input the deny list holds back, or a git repository sits above the staged copy"
            }
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Pin {
    pub version: String,
    pub sha256: String,
}

pub fn clean_env() -> Vec<(String, String)> {
    const INHERITED: [&str; 11] = [
        "HOME",
        "PATH",
        "USER",
        "LOGNAME",
        "LANG",
        "LC_ALL",
        "TMPDIR",
        "XDG_CONFIG_HOME",
        "XDG_DATA_HOME",
        "XDG_CACHE_HOME",
        "XDG_RUNTIME_DIR",
    ];
    let mut env: Vec<(String, String)> = INHERITED
        .iter()
        .filter_map(|name| Some((name.to_string(), std::env::var(name).ok()?)))
        .collect();
    env.push(("OFFRIG_NO_TELEMETRY".into(), "1".into()));
    env.push(("DO_NOT_TRACK".into(), "1".into()));
    env
}

impl Pin {
    pub fn verify(&self, binary: &Path) -> Result<(), Unsupported> {
        let bytes = fs::read(binary).map_err(|_| Unsupported::BinaryMissing)?;
        let digest: String = Sha256::digest(&bytes)
            .iter()
            .map(|byte| format!("{byte:02x}"))
            .collect();
        if !digest.eq_ignore_ascii_case(&self.sha256) {
            return Err(Unsupported::PinMismatch);
        }
        let mut child = Command::new(binary)
            .arg("--version")
            .env_clear()
            .envs(clean_env())
            .process_group(0)
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn()
            .map_err(|_| Unsupported::VersionMismatch)?;
        let give_up = Instant::now() + Duration::from_secs(5);
        let status = loop {
            match child.try_wait() {
                Ok(Some(status)) => break status,
                Ok(None) if Instant::now() < give_up => sleep(Duration::from_millis(10)),
                _ => {
                    let _ = child.kill();
                    let _ = child.wait();
                    return Err(Unsupported::VersionMismatch);
                }
            }
        };
        let mut shown = String::new();
        if let Some(mut out) = child.stdout.take() {
            let _ = out.read_to_string(&mut shown);
        }
        let pinned = shown
            .split_whitespace()
            .any(|word| word.trim_start_matches('v') == self.version);
        if status.success() && pinned {
            Ok(())
        } else {
            Err(Unsupported::VersionMismatch)
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RigEntry {
    pub name: String,
    pub enabled: bool,
    pub hosted: bool,
}

#[derive(Debug, thiserror::Error)]
pub enum Error {
    #[error("store: {0}")]
    Store(#[from] StoreError),
    #[error("ledger: {0}")]
    Ledger(#[from] busfactory_rigyard_admission::Error),
    #[error("journal: {0}")]
    Journal(#[from] busfactory_rigyard_journal::Error),
    #[error("not dispatched, {}: {}", .0.name(), .0.reason())]
    Unsupported(Unsupported),
    #[error("os: {0}")]
    Os(String),
    #[error("no job {0}")]
    NoJob(Uuid),
    #[error("trust: {0}")]
    Trust(#[from] busfactory_rigyard_trust::Refusal),
    #[error("write-back waits for a settled attempt, this one is {}", .0.as_str())]
    NotSettled(State),
    #[error("the rig's own digests do not match what came back, nothing was applied: {}", .0.join(", "))]
    Incomplete(Vec<String>),
}

fn listing_name(attempt_id: Uuid) -> String {
    format!(".rigyard-outputs-{attempt_id}.sha256")
}

pub struct Dispatched {
    pub state: State,
    pub child: Option<Child>,
}

pub struct Adapter {
    pub store: Store,
    pub store_dir: PathBuf,
    pub wrapper: PathBuf,
    pub offrig: PathBuf,
    pub pin: Pin,
    pub rigs: Vec<RigEntry>,
    pub work: PathBuf,
    pub policy: Policy,
    pub verify_outputs: bool,
}

struct Plan {
    rig: String,
    args: Vec<String>,
    relative: PathBuf,
    deadline_ms: u64,
}

impl Adapter {
    fn check(
        &self,
        job: &Job,
        ledger: &Ledger,
        redactor: &Redactor,
        admitted: &Admitted,
        attempt_id: Uuid,
        root: &Path,
    ) -> Result<Plan, Error> {
        use Unsupported as U;
        let refuse = |reason: U| Err(Error::Unsupported(reason));
        if !ledger.active()?.iter().any(|open| open == admitted) {
            return refuse(U::ReservationMissing);
        }
        let (Some(trusted), Some(_)) = (&job.trust.rig, &job.trust.project_trust_digest) else {
            return refuse(U::NotTrusted);
        };
        let rig = trusted.name.clone();
        if job.placement.allow_fallback {
            return refuse(U::FallbackAllowed);
        }
        match self.rigs.iter().find(|entry| entry.name == rig) {
            None => return refuse(U::RigUnknown),
            Some(entry) if !entry.enabled => return refuse(U::RigDisabled),
            Some(entry) if entry.hosted => return refuse(U::RigHosted),
            Some(_) => {}
        }
        for tag in &job.placement.requires {
            let tag = tag.as_str();
            if tag == "tty" {
                return refuse(U::TtyRequired);
            }
            if tag.starts_with("port:") || tag.starts_with("forward:") {
                return refuse(U::PortForward);
            }
            if tag == "snapshot" || tag.starts_with("snapshot:") {
                return refuse(U::Snapshot);
            }
            if tag == "hosted" || tag == "provider:hosted" {
                return refuse(U::RigHosted);
            }
        }
        let on_reserved_host = ledger
            .hosts(0)?
            .iter()
            .any(|host| host.host_id == admitted.host_id && host.aliases.contains(&rig));
        if !on_reserved_host
            || job
                .placement
                .pinned_target
                .as_ref()
                .is_some_and(|p| *p != rig)
        {
            return refuse(U::RigNotReserved);
        }
        for entry in &job.env {
            let name = entry.name.as_str();
            if name.is_empty()
                || name.contains('=')
                || name == "RIGYARD_ATTEMPT_ID"
                || name == "DO_NOT_TRACK"
                || name.starts_with("OFFRIG_")
            {
                return refuse(U::ReservedEnv);
            }
            let Some(value) = entry.value.as_deref() else {
                return refuse(U::SecretEnv);
            };
            if entry.redacted || credential_name(name) || !redactor.findings(value).is_empty() {
                return refuse(U::SecretEnv);
            }
        }
        if job
            .command
            .argv
            .iter()
            .chain([&job.command.cwd])
            .any(|word| !redactor.findings(word).is_empty())
        {
            return refuse(U::SecretCommand);
        }
        let relative = Path::new(&job.command.cwd);
        if job.command.cwd.is_empty()
            || relative.is_absolute()
            || relative
                .components()
                .any(|part| !matches!(part, Component::Normal(_) | Component::CurDir))
        {
            return refuse(U::CwdEscapes);
        }
        let base = fs::canonicalize(root).map_err(|_| Error::Unsupported(U::CwdEscapes))?;
        let cwd =
            fs::canonicalize(base.join(relative)).map_err(|_| Error::Unsupported(U::CwdEscapes))?;
        if !cwd.starts_with(&base) {
            return refuse(U::CwdEscapes);
        }
        if let Err(reason) = self.pin.verify(&self.offrig) {
            return refuse(reason);
        }
        let report = self.work.join(attempt_id.to_string()).join("report.json");
        let mut args: Vec<String> = [
            "run",
            "--rig",
            rig.as_str(),
            "--json=stream",
            "--report-file",
        ]
        .map(String::from)
        .to_vec();
        args.push(report.to_string_lossy().into_owned());
        args.extend(["--no-daemon", "--conflict", "fail", "-e"].map(String::from));
        args.push(format!("RIGYARD_ATTEMPT_ID={attempt_id}"));
        for entry in &job.env {
            args.push("-e".into());
            args.push(format!(
                "{}={}",
                entry.name,
                entry.value.as_deref().unwrap_or("")
            ));
        }
        args.push("--".into());
        if self.verify_outputs {
            let listing = listing_name(attempt_id);
            let tree = format!(
                "find . \\( -name .git -o -name target -o -name node_modules \\) -prune -o -type f ! -name '{listing}*'"
            );
            args.extend(["sh".to_owned(), "-c".to_owned()]);
            args.push(format!(
                "\"$@\"; rigyard_code=$?; {tree} -exec touch -c -t 203801010000 {{}} + >/dev/null 2>&1; {tree} -exec sha256sum {{}} + > {listing}.part 2>/dev/null; mv {listing}.part {listing}; exit $rigyard_code"
            ));
            args.push("rigyard-run".to_owned());
        }
        args.extend(job.command.argv.iter().cloned());
        Ok(Plan {
            rig,
            args,
            relative: cwd
                .strip_prefix(&base)
                .unwrap_or(Path::new(""))
                .to_path_buf(),
            deadline_ms: job.limits.execution_timeout_seconds.saturating_mul(1000),
        })
    }

    pub fn dispatch(
        &mut self,
        ledger: &Ledger,
        redactor: &Redactor,
        admitted: &Admitted,
        attempt_id: Uuid,
        root: &Path,
    ) -> Result<Dispatched, Error> {
        let job_id = admitted.job_id;
        let known = match self.store.status(attempt_id) {
            Ok(status) => Some(status),
            Err(StoreError::Refused(Refusal::UnknownAttempt)) => None,
            Err(other) => return Err(other.into()),
        };
        if let Some(status) = known.as_ref().filter(|s| s.state != State::IntentPersisted) {
            return Ok(Dispatched {
                state: status.state,
                child: None,
            });
        }
        let job = self
            .store
            .journal
            .job(job_id)?
            .ok_or(Error::NoJob(job_id))?;
        let checked = match self.check(&job, ledger, redactor, admitted, attempt_id, root) {
            Err(Error::Unsupported(reason)) => Err(reason),
            Err(other) => return Err(other),
            Ok(plan) => Ok(plan),
        };
        if known.is_none() {
            let rig = job.trust.rig.as_ref().map(|trusted| trusted.name.clone());
            let begun = self.store.begin(
                job_id,
                attempt_id,
                &DispatchIntent {
                    recorded_ms: now_ms(),
                    target: Target {
                        kind: if rig.is_some() {
                            TargetKind::Offrig
                        } else {
                            TargetKind::Unplaced
                        },
                        name: rig.unwrap_or_else(|| "none".into()),
                        arch: job.placement.platform,
                        id: None,
                    },
                    reservation_id: Some(admitted.reservation_id.clone()),
                    host_limit: Some(admitted.host_limit.clone()),
                },
            );
            if let Err(first) = begun {
                if self.store.adopt(attempt_id).is_err() {
                    return Err(first.into());
                }
            }
        }
        let status = self.store.status(attempt_id)?;
        if status.state != State::IntentPersisted {
            return Ok(Dispatched {
                state: status.state,
                child: None,
            });
        }
        let ticket = StartTicket {
            attempt_id,
            generation: status.generation,
        };
        let plan = match checked {
            Ok(plan) => plan,
            Err(reason) => {
                let message = format!(
                    "rejected before launch: {} ({})",
                    reason.name(),
                    reason.reason()
                );
                self.store
                    .reject_before_launch(attempt_id, now_ms(), &message)?;
                return Err(Error::Unsupported(reason));
            }
        };
        let dir = self.work.join(attempt_id.to_string());
        fs::DirBuilder::new()
            .recursive(true)
            .mode(0o700)
            .create(&dir)
            .map_err(|e| Error::Os(e.to_string()))?;
        let stage_dir = dir.join("stage");
        let staging = (|| {
            if let Some(above) = stage_dir
                .ancestors()
                .skip(1)
                .map(|dir| dir.join(".git"))
                .find(|marker| fs::symlink_metadata(marker).is_ok())
            {
                return Err(busfactory_rigyard_trust::Refusal::DeniedPath(format!(
                    "{} sits above the staged copy, so Offrig would take that repository as the project root",
                    above.display()
                )));
            }
            let _ = fs::remove_dir_all(&stage_dir);
            let staged = stage::stage(root, &self.policy, redactor)?;
            stage::materialize(root, &staged, &stage_dir)?;
            fs::create_dir_all(stage_dir.join(&plan.relative))?;
            Ok::<Staged, busfactory_rigyard_trust::Refusal>(staged)
        })();
        let staged = match staging {
            Ok(staged) => staged,
            Err(refusal) => {
                let reason = Unsupported::StagingRefused;
                let message = format!(
                    "rejected before launch: {} ({}): {refusal}",
                    reason.name(),
                    reason.reason()
                );
                self.store
                    .reject_before_launch(attempt_id, now_ms(), &message)?;
                return Err(Error::Unsupported(reason));
            }
        };
        let manifest = serde_json::to_vec(&staged).map_err(|e| Error::Os(e.to_string()))?;
        fs::write(dir.join("staged.json"), manifest).map_err(|e| Error::Os(e.to_string()))?;
        fs::write(dir.join("cwd"), plan.relative.to_string_lossy().as_bytes())
            .map_err(|e| Error::Os(e.to_string()))?;
        let log = |name: &str| {
            OpenOptions::new()
                .create(true)
                .append(true)
                .open(dir.join(name))
                .map_err(|e| Error::Os(e.to_string()))
        };
        let spawned = Command::new(&self.wrapper)
            .arg("dispatch")
            .arg("--store")
            .arg(&self.store_dir)
            .args(["--attempt", &attempt_id.to_string()])
            .args(["--generation", &ticket.generation.to_string()])
            .args(["--rig", &plan.rig])
            .arg("--cwd")
            .arg(stage_dir.join(&plan.relative))
            .args(["--pin-sha256", &self.pin.sha256])
            .args(["--pin-version", &self.pin.version])
            .args(["--deadline-ms", &plan.deadline_ms.to_string()])
            .arg("--")
            .arg(&self.offrig)
            .args(&plan.args)
            .process_group(0)
            .stdin(Stdio::null())
            .stdout(log("events.ndjson")?)
            .stderr(log("wrapper.stderr")?)
            .spawn();
        match spawned {
            Ok(child) => Ok(Dispatched {
                state: State::IntentPersisted,
                child: Some(child),
            }),
            Err(e) => {
                let message = format!("the wrapper could not be started: {e}");
                self.store
                    .reject_before_launch(attempt_id, now_ms(), &message)?;
                Err(Error::Os(message))
            }
        }
    }

    pub fn write_back(
        &mut self,
        redactor: &Redactor,
        attempt_id: Uuid,
        root: &Path,
    ) -> Result<Applied, Error> {
        let state = self.store.status(attempt_id)?.state;
        if state != State::Finished {
            return Err(Error::NotSettled(state));
        }
        let dir = self.work.join(attempt_id.to_string());
        let manifest = fs::read(dir.join("staged.json"))
            .map_err(|e| Error::Os(format!("no staged directory for attempt {attempt_id}: {e}")))?;
        let staged: Staged =
            serde_json::from_slice(&manifest).map_err(|e| Error::Os(e.to_string()))?;
        if self.verify_outputs {
            let relative = fs::read_to_string(dir.join("cwd")).unwrap_or_default();
            let name = listing_name(attempt_id);
            let listing = dir.join("stage").join(&relative).join(&name);
            let missing = match fs::read_to_string(&listing) {
                Err(_) => vec![name],
                Ok(listed) => {
                    let mut missing = Vec::new();
                    for line in listed.lines() {
                        let Some((hex, path)) = line.split_once("  ") else {
                            missing.push(line.to_owned());
                            continue;
                        };
                        let path =
                            Path::new(&relative).join(path.strip_prefix("./").unwrap_or(path));
                        let path = path.to_string_lossy().into_owned();
                        if !staged.entries.iter().any(|entry| entry.path == path) {
                            continue;
                        }
                        let arrived = fs::read(dir.join("stage").join(&path)).is_ok_and(|bytes| {
                            Digest::of(&bytes).as_str().strip_prefix("sha256:") == Some(hex)
                        });
                        if !arrived {
                            missing.push(path);
                        }
                    }
                    missing
                }
            };
            if !missing.is_empty() {
                self.hold(
                    attempt_id,
                    format!("write-back incomplete: {}", missing.join(", ")),
                )?;
                return Err(Error::Incomplete(missing));
            }
            fs::remove_file(&listing).map_err(|e| Error::Os(e.to_string()))?;
        }
        let applied =
            writeback::diff(&dir.join("stage"), &staged, &self.policy).and_then(|changes| {
                writeback::apply(
                    root,
                    &staged,
                    &changes,
                    &dir.join("preserve"),
                    &self.policy,
                    redactor,
                )
            });
        match applied {
            Ok(applied) => Ok(applied),
            Err(refusal) => {
                self.hold(attempt_id, format!("write-back refused: {refusal}"))?;
                Err(refusal.into())
            }
        }
    }

    fn hold(&mut self, attempt_id: Uuid, message: String) -> Result<(), Error> {
        let mut outcome = Outcome::unknown(UnknownReason::BareCodeWithoutProof);
        outcome.message = Some(message);
        self.store.journal.hold(
            attempt_id,
            now_ms(),
            &Evidence {
                started_ms: None,
                ended_ms: None,
                outcome,
                usage: Usage::default(),
                artifacts: Artifacts::default(),
                logs: Vec::new(),
            },
        )?;
        Ok(())
    }

    pub fn release_when_clear(
        &self,
        ledger: &mut Ledger,
        attempt_id: Uuid,
        tick: Tick,
    ) -> Result<bool, Error> {
        if self.store.holds_reservation(attempt_id)? {
            return Ok(false);
        }
        let attempt = self.store.journal.attempt(attempt_id)?;
        match attempt.intent.reservation_id {
            Some(id) => Ok(ledger.release(&id, tick)?),
            None => Ok(false),
        }
    }
}
