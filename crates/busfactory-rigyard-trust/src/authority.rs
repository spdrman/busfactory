use std::collections::{BTreeMap, BTreeSet};

use busfactory_rigyard_journal::schema::Digest;
use serde::{Deserialize, Serialize};
use sha2::{Digest as _, Sha256};
use subtle::ConstantTimeEq;

use crate::error::{Refusal, Result};
use crate::mac::{same, tag};

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Caller {
    pub name: String,
    pub operator: bool,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Grant {
    pub serial: u64,
    pub principal: String,
    pub project: String,
    pub rig: String,
    pub expires_ms: u64,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct SealedGrant {
    pub grant: Grant,
    pub mac: String,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Trusted {
    pub project_digest: Digest,
    pub rig_digest: Digest,
}

pub struct Authority {
    grant_key: [u8; 32],
    callers: Vec<([u8; 32], Caller)>,
    rigs: BTreeMap<String, [u8; 32]>,
    revoked_serials: BTreeSet<u64>,
    revoked_principals: BTreeSet<String>,
    revoked_rigs: BTreeSet<String>,
    last_serial: u64,
}

pub fn worker_proof(rig_key: &[u8; 32], rig: &str, nonce: &[u8]) -> String {
    todo!()
}

impl Authority {
    pub fn new(grant_key: [u8; 32]) -> Self {
        Self {
            grant_key,
            callers: Vec::new(),
            rigs: BTreeMap::new(),
            revoked_serials: BTreeSet::new(),
            revoked_principals: BTreeSet::new(),
            revoked_rigs: BTreeSet::new(),
            last_serial: 0,
        }
    }

    pub fn enroll(&mut self, name: &str, operator: bool, token: &str) -> Result<()> {
        todo!()
    }

    pub fn register_rig(&mut self, name: &str, key: [u8; 32]) {
        self.rigs.insert(name.into(), key);
    }

    pub fn authenticate(&self, token: &str) -> Result<Caller> {
        todo!()
    }

    fn seal(&self, grant: &Grant) -> String {
        tag(
            &self.grant_key,
            &[
                b"grant",
                &grant.serial.to_be_bytes(),
                grant.principal.as_bytes(),
                grant.project.as_bytes(),
                grant.rig.as_bytes(),
                &grant.expires_ms.to_be_bytes(),
            ],
        )
    }

    pub fn issue(
        &mut self,
        operator_token: &str,
        principal: &str,
        project: &str,
        rig: &str,
        expires_ms: u64,
    ) -> Result<SealedGrant> {
        todo!()
    }

    pub fn authorize(
        &self,
        token: &str,
        sealed: &SealedGrant,
        project: &str,
        rig: &str,
        now_ms: u64,
    ) -> Result<(Caller, Trusted)> {
        todo!()
    }

    pub fn verify_worker(&self, rig: &str, nonce: &[u8], proof: &str) -> Result<()> {
        todo!()
    }

    pub fn revoke_principal(&mut self, name: &str) {
        self.revoked_principals.insert(name.into());
    }

    pub fn revoke_grant(&mut self, serial: u64) {
        self.revoked_serials.insert(serial);
    }

    pub fn revoke_rig(&mut self, name: &str) {
        self.revoked_rigs.insert(name.into());
    }
}
