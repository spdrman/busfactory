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
    last_nonce: u64,
    issued_nonces: BTreeSet<String>,
}

pub fn worker_proof(rig_key: &[u8; 32], rig: &str, nonce: &[u8]) -> String {
    tag(rig_key, &[b"worker", rig.as_bytes(), nonce])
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
            last_nonce: 0,
            issued_nonces: BTreeSet::new(),
        }
    }

    pub fn enroll(&mut self, name: &str, operator: bool, token: &str) -> Result<()> {
        if token.len() < 16 || name.is_empty() {
            return Err(Refusal::WeakSecret("token"));
        }
        self.callers.push((
            Sha256::digest(token.as_bytes()).into(),
            Caller {
                name: name.into(),
                operator,
            },
        ));
        Ok(())
    }

    pub fn register_rig(&mut self, name: &str, key: [u8; 32]) {
        self.rigs.insert(name.into(), key);
    }

    pub fn authenticate(&self, token: &str) -> Result<Caller> {
        let digest: [u8; 32] = Sha256::digest(token.as_bytes()).into();
        self.callers
            .iter()
            .fold(None, |found, (known, who)| {
                if bool::from(known.ct_eq(&digest)) {
                    Some(who)
                } else {
                    found
                }
            })
            .filter(|who| !self.revoked_principals.contains(&who.name))
            .cloned()
            .ok_or(Refusal::Unauthenticated)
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
        if !self.authenticate(operator_token)?.operator {
            return Err(Refusal::OperatorOnly("issue a grant"));
        }
        self.last_serial += 1;
        let grant = Grant {
            serial: self.last_serial,
            principal: principal.into(),
            project: project.into(),
            rig: rig.into(),
            expires_ms,
        };
        let mac = self.seal(&grant);
        Ok(SealedGrant { grant, mac })
    }

    pub fn authorize(
        &self,
        token: &str,
        sealed: &SealedGrant,
        project: &str,
        rig: &str,
        now_ms: u64,
    ) -> Result<(Caller, Trusted)> {
        let caller = self.authenticate(token)?;
        let grant = &sealed.grant;
        if !same(&self.seal(grant), &sealed.mac) {
            return Err(Refusal::SpoofedGrant);
        }
        if self.revoked_serials.contains(&grant.serial) {
            return Err(Refusal::RevokedGrant);
        }
        if now_ms >= grant.expires_ms {
            return Err(Refusal::ExpiredGrant);
        }
        if grant.principal != caller.name {
            return Err(Refusal::NotCovered("principal"));
        }
        if grant.project != project {
            return Err(Refusal::NotCovered("project"));
        }
        if grant.rig != rig || !self.rigs.contains_key(rig) || self.revoked_rigs.contains(rig) {
            return Err(Refusal::NotCovered("rig"));
        }
        let digest = |kind: &str, name: &str| {
            Digest::of(format!("{kind}\0{name}\0{}\0{}", grant.serial, sealed.mac).as_bytes())
        };
        Ok((
            caller,
            Trusted {
                project_digest: digest("project", project),
                rig_digest: digest("rig", rig),
            },
        ))
    }

    pub fn challenge(&mut self) -> String {
        self.last_nonce += 1;
        let nonce = tag(&self.grant_key, &[b"nonce", &self.last_nonce.to_be_bytes()]);
        self.issued_nonces.insert(nonce.clone());
        nonce
    }

    pub fn verify_worker(&mut self, rig: &str, nonce: &str, proof: &str) -> Result<()> {
        let unproven = || Refusal::WorkerUnproven(rig.into());
        let issued = self.issued_nonces.remove(nonce);
        let key = self.rigs.get(rig).ok_or_else(unproven)?;
        if !issued || self.revoked_rigs.contains(rig) {
            return Err(unproven());
        }
        if same(&worker_proof(key, rig, nonce.as_bytes()), proof) {
            Ok(())
        } else {
            Err(unproven())
        }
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
