use std::collections::BTreeSet;
use std::fs::{self, File, OpenOptions, TryLockError};
use std::io::Write;
use std::os::unix::fs::PermissionsExt;
use std::path::{Component, Path, PathBuf};

use busfactory_rigyard_journal::schema::Digest;

use crate::error::{Refusal, Result};
use crate::policy::{Policy, Verdict};
use crate::redact::Redactor;
use crate::stage::{escapes, Kind, Staged};

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Change {
    Write {
        path: String,
        bytes: Vec<u8>,
        executable: bool,
    },
    Delete {
        path: String,
    },
    Link {
        path: String,
        target: String,
    },
}

impl Change {
    fn path(&self) -> &str {
        match self {
            Self::Write { path, .. } | Self::Delete { path } | Self::Link { path, .. } => path,
        }
    }
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Applied {
    pub written: Vec<String>,
    pub deleted: Vec<String>,
    pub linked: Vec<String>,
    pub skipped: Vec<String>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
enum State {
    Absent,
    File(Digest),
    Link(String),
    Other,
}

fn state(path: &Path) -> Result<State> {
    match fs::symlink_metadata(path) {
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(State::Absent),
        Err(error) => Err(error.into()),
        Ok(meta) if meta.file_type().is_symlink() => Ok(State::Link(
            fs::read_link(path)?.to_string_lossy().into_owned(),
        )),
        Ok(meta) if meta.is_file() => Ok(State::File(Digest::of(&fs::read(path)?))),
        Ok(_) => Ok(State::Other),
    }
}

fn write_temp(
    root: &Path,
    path: &str,
    bytes: &[u8],
    executable: bool,
    n: usize,
) -> Result<(PathBuf, PathBuf)> {
    let target = root.join(path);
    let parent = target.parent().unwrap_or(root);
    fs::create_dir_all(parent)?;
    let name = target
        .file_name()
        .map(|name| name.to_string_lossy().into_owned())
        .unwrap_or_default();
    let temp = parent.join(format!(".{name}.rigyard-{n}"));
    let mut file = OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(&temp)?;
    file.write_all(bytes)?;
    file.set_permissions(fs::Permissions::from_mode(if executable {
        0o755
    } else {
        0o644
    }))?;
    Ok((temp, target))
}

fn keep_both(
    root: &Path,
    preserve: &Path,
    changes: &[&Change],
    conflicts: &[String],
) -> Result<PathBuf> {
    let mut seed = Vec::new();
    for change in changes
        .iter()
        .filter(|c| conflicts.iter().any(|p| p == c.path()))
    {
        seed.extend_from_slice(change.path().as_bytes());
        if let Change::Write { bytes, .. } = change {
            seed.extend_from_slice(bytes);
        }
    }
    let id = Digest::of(&seed);
    let dir = preserve.join(format!("conflict-{}", &id.as_str()[7..23]));
    for change in changes
        .iter()
        .filter(|c| conflicts.iter().any(|p| p == c.path()))
    {
        let path = change.path();
        let local = root.join(path);
        let kept = dir.join(path);
        if let Some(parent) = kept.parent() {
            fs::create_dir_all(parent)?;
        }
        let beside = |suffix: &str| PathBuf::from(format!("{}.{suffix}", kept.display()));
        match state(&local)? {
            State::File(_) => {
                fs::copy(&local, beside("local"))?;
            }
            State::Link(target) => fs::write(beside("local-link"), target)?,
            State::Absent | State::Other => fs::write(beside("local-absent"), b"")?,
        }
        match change {
            Change::Write { bytes, .. } => fs::write(beside("remote"), bytes)?,
            Change::Link { target, .. } => fs::write(beside("remote-link"), target)?,
            Change::Delete { .. } => fs::write(beside("remote-deleted"), b"")?,
        }
    }
    Ok(dir)
}

pub fn apply(
    root: &Path,
    base: &Staged,
    changes: &[Change],
    preserve: &Path,
    policy: &Policy,
    redactor: &Redactor,
) -> Result<Applied> {
    todo!()
}
