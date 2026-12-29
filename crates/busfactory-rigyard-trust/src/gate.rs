use std::collections::BTreeMap;
use std::fs::{self, OpenOptions};
use std::io::Write;
use std::path::{Path, PathBuf};

use busfactory_rigyard_journal::schema::{EnvEntry, Evidence, InputKind, Job, Receipt};
use busfactory_rigyard_journal::{journal::Submitted, Journal};
use uuid::Uuid;

use crate::authority::{Authority, SealedGrant};
use crate::error::{Refusal, Result};
use crate::lanes::Lane;
use crate::policy::Policy;
use crate::redact::{credential_name, Redactor};
use crate::stage::{stage, Staged};

pub struct Gate {
    pub authority: Authority,
    pub policy: Policy,
    pub journal: Journal,
    pub redactor: Redactor,
    pub logs: PathBuf,
}

pub struct Sent {
    pub submitted: Submitted,
    pub staged: Staged,
    pub env: Vec<(String, String)>,
}

impl Gate {
    #[allow(clippy::too_many_arguments)]
    pub fn submit(
        &mut self,
        token: &str,
        grant: &SealedGrant,
        mut job: Job,
        root: &Path,
        client_env: &[(String, String)],
        lane: Option<&Lane>,
        now_ms: u64,
    ) -> Result<Sent> {
        let rig = job
            .trust
            .rig
            .as_ref()
            .map(|rig| rig.name.clone())
            .ok_or(Refusal::NotCovered("rig"))?;
        let (caller, trusted) =
            self.authority
                .authorize(token, grant, &job.trust.project, &rig, now_ms)?;
        if job.principal.name != caller.name {
            return Err(Refusal::SpoofedIdentity {
                claimed: job.principal.name,
                actual: caller.name,
            });
        }
        if lane.is_some_and(|lane| {
            job.lane.as_deref() != Some(lane.name.as_str()) || lane.project != job.trust.project
        }) {
            return Err(Refusal::NotCovered("lane"));
        }
        self.redactor.learn(
            client_env
                .iter()
                .filter(|(name, _)| credential_name(name))
                .map(|(_, value)| value),
        );
        for word in job.command.argv.iter().chain([&job.command.cwd]) {
            if let Some(kind) = self.redactor.findings(word).first().copied() {
                return Err(Refusal::SecretFound {
                    place: "the command line".into(),
                    kind,
                });
            }
        }
        let staged = stage(root, &self.policy, &self.redactor)?;
        let forwarded: BTreeMap<&String, &String> = client_env
            .iter()
            .filter(|(name, _)| self.policy.allow_env.contains(name))
            .map(|(name, value)| (name, value))
            .collect();
        for (name, value) in &forwarded {
            if credential_name(name) || !self.redactor.findings(value).is_empty() {
                return Err(Refusal::DeniedEnv((*name).clone()));
            }
        }
        job.env = forwarded
            .iter()
            .map(|(name, value)| EnvEntry {
                name: (*name).clone(),
                value: Some((*value).clone()),
                redacted: false,
            })
            .collect();
        let mut env: Vec<(String, String)> = forwarded
            .iter()
            .map(|(name, value)| ((*name).clone(), (*value).clone()))
            .collect();
        if let Some(lane) = lane {
            env.extend(lane.env());
        }
        job.trust.project_trust_digest = Some(trusted.project_digest);
        if let Some(rig) = job.trust.rig.as_mut() {
            rig.trust_digest = trusted.rig_digest;
        }
        job.input.kind = InputKind::Tree;
        job.input.digest = Some(staged.tree_digest.clone());
        let submitted = self.journal.submit(&job)?;
        Ok(Sent {
            submitted,
            staged,
            env,
        })
    }

    fn owned(&self, token: &str, job_id: Uuid) -> Result<Job> {
        let caller = self.authority.authenticate(token)?;
        let job = self.journal.job(job_id)?.ok_or(Refusal::NoAccess)?;
        if caller.operator || job.principal.name == caller.name {
            Ok(job)
        } else {
            Err(Refusal::NoAccess)
        }
    }

    pub fn cancel(&mut self, token: &str, job_id: Uuid, now_ms: u64) -> Result<bool> {
        self.owned(token, job_id)?;
        Ok(self.journal.request_cancel(job_id, now_ms)?)
    }

    pub fn read_log(&self, token: &str, job_id: Uuid) -> Result<String> {
        self.owned(token, job_id)?;
        match fs::read_to_string(self.logs.join(format!("{job_id}.log"))) {
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(String::new()),
            other => Ok(other?),
        }
    }

    pub fn append_log(&self, job_id: Uuid, stream: &str, text: &str) -> Result<()> {
        fs::create_dir_all(&self.logs)?;
        let mut file = OpenOptions::new()
            .create(true)
            .append(true)
            .open(self.logs.join(format!("{job_id}.log")))?;
        writeln!(file, "{stream}: {}", self.redactor.redact(text))?;
        Ok(())
    }

    pub fn close(
        &mut self,
        attempt_id: Uuid,
        now_ms: u64,
        mut evidence: Evidence,
    ) -> Result<Receipt> {
        let clean = |text: &String| self.redactor.redact(text);
        evidence.outcome.message = evidence.outcome.message.as_ref().map(clean);
        evidence.outcome.error_code = evidence.outcome.error_code.as_ref().map(clean);
        evidence.artifacts.missing = evidence.artifacts.missing.iter().map(clean).collect();
        evidence.artifacts.left_out = evidence.artifacts.left_out.iter().map(clean).collect();
        for artifact in &mut evidence.artifacts.files {
            artifact.name = clean(&artifact.name);
        }
        Ok(self.journal.close(attempt_id, now_ms, &evidence)?)
    }
}
