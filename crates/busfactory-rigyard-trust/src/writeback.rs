use std::collections::{BTreeMap, BTreeSet};
use std::fs::{self, File, OpenOptions, TryLockError};
use std::io::Write;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};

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

pub fn diff(dir: &Path, base: &Staged, policy: &Policy) -> Result<Vec<Change>> {
    let dir = fs::canonicalize(dir)?;
    let synced: BTreeMap<&str, &Kind> = base
        .entries
        .iter()
        .map(|entry| (entry.path.as_str(), &entry.kind))
        .collect();
    let mut found: BTreeMap<String, Change> = BTreeMap::new();
    let mut unchanged = BTreeSet::new();
    let mut total = 0u64;
    let mut pending = vec![(dir.clone(), String::new())];
    while let Some((here, relative_dir)) = pending.pop() {
        for item in fs::read_dir(&here)? {
            let item = item?;
            let name = item
                .file_name()
                .into_string()
                .map_err(|raw| Refusal::BadPath(raw.to_string_lossy().into_owned()))?;
            if name.starts_with(".offrig-writeback-stage.") {
                continue;
            }
            let relative = if relative_dir.is_empty() {
                name
            } else {
                format!("{relative_dir}/{name}")
            };
            let meta = fs::symlink_metadata(item.path())?;
            let file_type = meta.file_type();
            let was = synced.get(relative.as_str()).copied();
            if file_type.is_dir() {
                pending.push((item.path(), relative));
            } else if file_type.is_symlink() {
                let target = fs::read_link(item.path())?.to_string_lossy().into_owned();
                if matches!(was, Some(Kind::Link { target: old }) if *old == target) {
                    unchanged.insert(relative);
                } else {
                    found.insert(
                        relative.clone(),
                        Change::Link {
                            path: relative,
                            target,
                        },
                    );
                }
            } else if file_type.is_file() {
                if meta.len() > policy.max_file_bytes {
                    return Err(Refusal::TooLarge(relative));
                }
                total += meta.len();
                if total > policy.max_total_bytes {
                    return Err(Refusal::TooLarge("the tree".into()));
                }
                let bytes = fs::read(item.path())?;
                let executable = meta.permissions().mode() & 0o111 != 0;
                let same = matches!(
                    was,
                    Some(Kind::File { digest, executable: old, .. })
                        if *digest == Digest::of(&bytes) && *old == executable
                );
                if same {
                    unchanged.insert(relative);
                } else {
                    found.insert(
                        relative.clone(),
                        Change::Write {
                            path: relative,
                            bytes,
                            executable,
                        },
                    );
                }
            }
        }
    }
    for entry in &base.entries {
        if !found.contains_key(&entry.path) && !unchanged.contains(&entry.path) {
            found.insert(
                entry.path.clone(),
                Change::Delete {
                    path: entry.path.clone(),
                },
            );
        }
    }
    Ok(found.into_values().collect())
}

pub fn apply(
    root: &Path,
    base: &Staged,
    changes: &[Change],
    preserve: &Path,
    policy: &Policy,
    redactor: &Redactor,
) -> Result<Applied> {
    let root = fs::canonicalize(root)?;
    fs::create_dir_all(preserve)?;
    let lock = File::open(&root)?;
    match lock.try_lock() {
        Ok(()) => {}
        Err(TryLockError::WouldBlock) => return Err(Refusal::WriteBackBusy),
        Err(TryLockError::Error(error)) => return Err(error.into()),
    }

    let mut applied = Applied::default();
    let mut seen = BTreeSet::new();
    let mut work: Vec<&Change> = Vec::new();
    for change in changes {
        let path = change.path();
        let plain = !path.contains('\0')
            && !path.starts_with('/')
            && path.split('/').all(|part| !matches!(part, "" | "." | ".."));
        if !plain || !seen.insert(path) {
            return Err(Refusal::BadPath(path.into()));
        }
        match policy.verdict(path) {
            Verdict::Denied => return Err(Refusal::DeniedPath(path.into())),
            Verdict::NotListed => applied.skipped.push(path.into()),
            Verdict::Allowed => work.push(change),
        }
    }

    let linked_here: BTreeSet<&str> = work
        .iter()
        .filter_map(|change| match change {
            Change::Link { path, .. } => Some(path.as_str()),
            _ => None,
        })
        .collect();
    for change in &work {
        let path = change.path();
        let parts: Vec<&str> = path.split('/').collect();
        let mut walked = root.clone();
        for (at, part) in parts.iter().enumerate() {
            walked.push(part);
            let last = at + 1 == parts.len();
            let through_new_link = !last && linked_here.contains(parts[..=at].join("/").as_str());
            let is_link =
                fs::symlink_metadata(&walked).is_ok_and(|meta| meta.file_type().is_symlink());
            if through_new_link || (is_link && (!last || matches!(change, Change::Write { .. }))) {
                return Err(Refusal::SymlinkEscape(path.into()));
            }
        }
        let scanned = match change {
            Change::Write { bytes, .. } => String::from_utf8_lossy(bytes).into_owned(),
            Change::Link { target, .. } => {
                let mut prefix = String::new();
                let mut crosses_new_link = false;
                for part in parts[..parts.len() - 1]
                    .iter()
                    .copied()
                    .chain(target.split('/'))
                {
                    if !prefix.is_empty() {
                        prefix.push('/');
                    }
                    prefix.push_str(part);
                    crosses_new_link |= linked_here.contains(prefix.as_str());
                }
                let parent = root.join(parts[..parts.len() - 1].join("/"));
                if crosses_new_link || escapes(&root, &parent, target) {
                    return Err(Refusal::SymlinkEscape(path.into()));
                }
                target.clone()
            }
            Change::Delete { .. } => String::new(),
        };
        if let Some(kind) = redactor.findings(&scanned).first().copied() {
            return Err(Refusal::SecretFound {
                place: path.into(),
                kind,
            });
        }
        if let Some(kind) = redactor.findings(path).first().copied() {
            return Err(Refusal::SecretFound {
                place: "a path name".into(),
                kind,
            });
        }
    }

    let mut conflicts = Vec::new();
    for change in &work {
        let path = change.path();
        let synced =
            base.entries
                .iter()
                .find(|entry| entry.path == path)
                .map_or(State::Absent, |entry| match &entry.kind {
                    Kind::File { digest, .. } => State::File(digest.clone()),
                    Kind::Link { target } => State::Link(target.clone()),
                });
        let remote = match change {
            Change::Write { bytes, .. } => State::File(Digest::of(bytes)),
            Change::Delete { .. } => State::Absent,
            Change::Link { target, .. } => State::Link(target.clone()),
        };
        let current = state(&root.join(path))?;
        if current != synced && current != remote {
            conflicts.push(path.to_string());
        }
    }
    if !conflicts.is_empty() {
        let mut seed = Vec::new();
        for change in &work {
            seed.extend_from_slice(change.path().as_bytes());
            if let Change::Write { bytes, .. } = change {
                seed.extend_from_slice(bytes);
            }
        }
        let id = Digest::of(&seed);
        let preserved = preserve.join(format!("conflict-{}", &id.as_str()[7..23]));
        for change in &work {
            let path = change.path();
            let kept = preserved.join(path);
            if let Some(parent) = kept.parent() {
                fs::create_dir_all(parent)?;
            }
            let beside = |suffix: &str| PathBuf::from(format!("{}.{suffix}", kept.display()));
            if conflicts.iter().any(|conflict| conflict == path) {
                let local = root.join(path);
                match state(&local)? {
                    State::File(_) => {
                        fs::copy(&local, beside("local"))?;
                    }
                    State::Link(target) => fs::write(beside("local-link"), target)?,
                    State::Absent | State::Other => fs::write(beside("local-absent"), b"")?,
                }
            }
            match change {
                Change::Write { bytes, .. } => fs::write(beside("remote"), bytes)?,
                Change::Link { target, .. } => fs::write(beside("remote-link"), target)?,
                Change::Delete { .. } => fs::write(beside("remote-deleted"), b"")?,
            }
        }
        return Err(Refusal::Conflict {
            paths: conflicts,
            preserved,
        });
    }

    let mut temps = Vec::new();
    for change in &work {
        if let Change::Write {
            path,
            bytes,
            executable,
        } = change
        {
            let n = temps.len();
            let made = (|| -> Result<(PathBuf, PathBuf)> {
                let target = root.join(path);
                let parent = target.parent().unwrap_or(&root);
                fs::create_dir_all(parent)?;
                let name = target
                    .file_name()
                    .map(|name| name.to_string_lossy().into_owned())
                    .unwrap_or_default();
                let temp = parent.join(format!(".{name}.rigyard-{}-{n}", std::process::id()));
                let mut file = OpenOptions::new()
                    .write(true)
                    .create_new(true)
                    .open(&temp)?;
                file.write_all(bytes)?;
                file.set_permissions(fs::Permissions::from_mode(if *executable {
                    0o755
                } else {
                    0o644
                }))?;
                Ok((temp, target))
            })();
            match made {
                Ok(pair) => temps.push(pair),
                Err(error) => {
                    for (temp, _) in &temps {
                        let _ = fs::remove_file(temp);
                    }
                    return Err(error);
                }
            }
        }
    }
    for (temp, target) in temps {
        fs::rename(temp, target)?;
    }
    for change in &work {
        match change {
            Change::Write { path, .. } => applied.written.push(path.clone()),
            Change::Delete { path } => {
                match fs::remove_file(root.join(path)) {
                    Err(error) if error.kind() != std::io::ErrorKind::NotFound => {
                        return Err(error.into())
                    }
                    _ => {}
                }
                applied.deleted.push(path.clone());
            }
            Change::Link { path, target } => {
                let at = root.join(path);
                if let Some(parent) = at.parent() {
                    fs::create_dir_all(parent)?;
                }
                match fs::remove_file(&at) {
                    Err(error) if error.kind() != std::io::ErrorKind::NotFound => {
                        return Err(error.into())
                    }
                    _ => {}
                }
                std::os::unix::fs::symlink(target, &at)?;
                applied.linked.push(path.clone());
            }
        }
    }
    Ok(applied)
}
