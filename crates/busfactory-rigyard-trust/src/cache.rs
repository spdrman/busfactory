use std::fs;
use std::path::{Path, PathBuf};

use busfactory_rigyard_journal::schema::Digest;
use serde::{Deserialize, Serialize};
use sha2::{Digest as _, Sha256};

use crate::error::{Refusal, Result};
use crate::mac::{hex, same, tag};

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Scope {
    pub project: String,
    pub principal: String,
}

#[derive(Serialize, Deserialize)]
struct Header {
    project: String,
    principal: String,
    inputs: String,
    content: String,
    mac: String,
}

pub struct Cache {
    root: PathBuf,
    key: [u8; 32],
}

impl Cache {
    pub fn open(root: &Path, key: [u8; 32]) -> Result<Self> {
        todo!()
    }

    fn scope_dir(&self, scope: &Scope) -> PathBuf {
        let id = Sha256::digest(format!("{}\0{}", scope.project, scope.principal));
        self.root.join(&hex(&id)[..32])
    }

    fn entry_path(&self, scope: &Scope, inputs: &Digest) -> PathBuf {
        self.scope_dir(scope)
            .join(format!("{}.entry", inputs.as_str().replace(':', "-")))
    }

    fn mac(&self, header: &Header) -> String {
        tag(
            &self.key,
            &[
                b"cache",
                header.project.as_bytes(),
                header.principal.as_bytes(),
                header.inputs.as_bytes(),
                header.content.as_bytes(),
            ],
        )
    }

    pub fn put(&self, scope: &Scope, inputs: &Digest, bytes: &[u8]) -> Result<()> {
        todo!()
    }

    fn verified(&self, scope: &Scope, inputs: &Digest, raw: &[u8]) -> Option<Vec<u8>> {
        let split = raw.iter().position(|byte| *byte == b'\n')?;
        let header: Header = serde_json::from_slice(&raw[..split]).ok()?;
        let body = &raw[split + 1..];
        let genuine = same(&self.mac(&header), &header.mac)
            && header.project == scope.project
            && header.principal == scope.principal
            && header.inputs == inputs.as_str()
            && header.content == Digest::of(body).as_str();
        genuine.then(|| body.to_vec())
    }

    pub fn get(&self, scope: &Scope, inputs: &Digest) -> Result<Option<Vec<u8>>> {
        todo!()
    }

    pub fn purge(&self, scope: &Scope) -> Result<usize> {
        todo!()
    }
}
