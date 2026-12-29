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
        fs::create_dir_all(root)?;
        Ok(Self {
            root: root.to_path_buf(),
            key,
        })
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
        let mut header = Header {
            project: scope.project.clone(),
            principal: scope.principal.clone(),
            inputs: inputs.as_str().into(),
            content: Digest::of(bytes).as_str().into(),
            mac: String::new(),
        };
        header.mac = self.mac(&header);
        let mut raw = serde_json::to_vec(&header).map_err(|e| Refusal::Io(e.to_string()))?;
        raw.push(b'\n');
        raw.extend_from_slice(bytes);
        let path = self.entry_path(scope, inputs);
        fs::create_dir_all(self.scope_dir(scope))?;
        let temp = path.with_extension("tmp");
        fs::write(&temp, raw)?;
        fs::rename(temp, path)?;
        Ok(())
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
        let path = self.entry_path(scope, inputs);
        let raw = match fs::read(&path) {
            Ok(raw) => raw,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(None),
            Err(error) => return Err(error.into()),
        };
        if let Some(body) = self.verified(scope, inputs, &raw) {
            return Ok(Some(body));
        }
        let aside = self.root.join("quarantine");
        fs::create_dir_all(&aside)?;
        let name = format!(
            "{}-{}",
            hex(&Sha256::digest(&raw))[..16].to_owned(),
            inputs.as_str().replace(':', "-")
        );
        fs::rename(&path, aside.join(name))?;
        Err(Refusal::CacheTampered(inputs.as_str().into()))
    }

    pub fn purge(&self, scope: &Scope) -> Result<usize> {
        let dir = self.scope_dir(scope);
        let count = match fs::read_dir(&dir) {
            Ok(listing) => listing.count(),
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(0),
            Err(error) => return Err(error.into()),
        };
        fs::remove_dir_all(dir)?;
        Ok(count)
    }
}
