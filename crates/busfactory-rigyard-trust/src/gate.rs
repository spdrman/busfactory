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
        todo!()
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
        todo!()
    }

    pub fn read_log(&self, token: &str, job_id: Uuid) -> Result<String> {
        todo!()
    }

    pub fn append_log(&self, job_id: Uuid, stream: &str, text: &str) -> Result<()> {
        todo!()
    }

    pub fn close(
        &mut self,
        attempt_id: Uuid,
        now_ms: u64,
        mut evidence: Evidence,
    ) -> Result<Receipt> {
        todo!()
    }
}
