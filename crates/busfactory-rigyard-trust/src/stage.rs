use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::path::{Component, Path, PathBuf};

use busfactory_rigyard_journal::schema::Digest;
use serde::{Deserialize, Serialize};

use crate::error::{Refusal, Result};
use crate::policy::{Policy, Verdict};
use crate::redact::Redactor;

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum Kind {
    File {
        digest: Digest,
        size: u64,
        executable: bool,
    },
    Link {
        target: String,
    },
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Entry {
    pub path: String,
    pub kind: Kind,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Staged {
    pub entries: Vec<Entry>,
    pub left_out: Vec<String>,
    pub tree_digest: Digest,
}

fn resolve(base: PathBuf, target: &Path, depth: u32) -> Option<PathBuf> {
    if depth > 40 {
        return None;
    }
    let mut current = if target.is_absolute() {
        PathBuf::from("/")
    } else {
        base
    };
    for part in target.components() {
        match part {
            Component::RootDir | Component::Prefix(_) | Component::CurDir => {}
            Component::ParentDir => {
                current.pop();
            }
            Component::Normal(name) => {
                current.push(name);
                if fs::symlink_metadata(&current).is_ok_and(|meta| meta.file_type().is_symlink()) {
                    let link = fs::read_link(&current).ok()?;
                    current.pop();
                    current = resolve(current, &link, depth + 1)?;
                }
            }
        }
    }
    Some(current)
}

pub fn escapes(root: &Path, link_parent: &Path, target: &str) -> bool {
    let mut depth = link_parent
        .strip_prefix(root)
        .map_or(0, |inside| inside.components().count());
    let climbs_out = Path::new(target).components().any(|part| match part {
        Component::ParentDir if depth == 0 => true,
        Component::ParentDir => {
            depth -= 1;
            false
        }
        Component::Normal(_) => {
            depth += 1;
            false
        }
        _ => false,
    });
    climbs_out
        || Path::new(target).is_absolute()
        || resolve(link_parent.to_path_buf(), Path::new(target), 0)
            .is_none_or(|real| !real.starts_with(root))
}

struct Walk<'a> {
    root: &'a Path,
    policy: &'a Policy,
    redactor: &'a Redactor,
    entries: Vec<Entry>,
    left_out: Vec<String>,
    total: u64,
}

impl Walk<'_> {
    fn scan(&self, place: &str, text: &str) -> Result<()> {
        match self.redactor.findings(text).first().copied() {
            Some(kind) => Err(Refusal::SecretFound {
                place: place.into(),
                kind,
            }),
            None => Ok(()),
        }
    }

    fn directory(&mut self, dir: &Path, relative_dir: &str) -> Result<()> {
        let mut listing = fs::read_dir(dir)?.collect::<std::io::Result<Vec<_>>>()?;
        listing.sort_by_key(|entry| entry.file_name());
        for item in listing {
            let name = item
                .file_name()
                .into_string()
                .map_err(|raw| Refusal::BadPath(raw.to_string_lossy().into_owned()))?;
            self.scan("a path name", &name)?;
            let relative = if relative_dir.is_empty() {
                name
            } else {
                format!("{relative_dir}/{name}")
            };
            let meta = fs::symlink_metadata(item.path())?;
            let file_type = meta.file_type();
            let verdict = self.policy.verdict(&relative);
            if file_type.is_dir() {
                if verdict == Verdict::Denied
                    || (verdict != Verdict::Allowed && !self.policy.reaches_into(&relative))
                {
                    self.left_out.push(format!("{relative}/"));
                } else {
                    self.directory(&item.path(), &relative)?;
                }
            } else if verdict != Verdict::Allowed {
                self.left_out.push(relative);
            } else if file_type.is_symlink() {
                let target = fs::read_link(item.path())?
                    .into_os_string()
                    .into_string()
                    .map_err(|_| Refusal::BadPath(relative.clone()))?;
                if escapes(self.root, dir, &target) {
                    return Err(Refusal::SymlinkEscape(relative));
                }
                self.scan(&relative, &target)?;
                self.entries.push(Entry {
                    path: relative,
                    kind: Kind::Link { target },
                });
            } else if file_type.is_file() {
                if meta.len() > self.policy.max_file_bytes {
                    return Err(Refusal::TooLarge(relative));
                }
                self.total += meta.len();
                if self.total > self.policy.max_total_bytes {
                    return Err(Refusal::TooLarge("the tree".into()));
                }
                let bytes = fs::read(item.path())?;
                self.scan(&relative, &String::from_utf8_lossy(&bytes))?;
                self.entries.push(Entry {
                    path: relative,
                    kind: Kind::File {
                        digest: Digest::of(&bytes),
                        size: meta.len(),
                        executable: meta.permissions().mode() & 0o111 != 0,
                    },
                });
            } else {
                self.left_out.push(relative);
            }
        }
        Ok(())
    }
}

pub fn stage(root: &Path, policy: &Policy, redactor: &Redactor) -> Result<Staged> {
    let root = fs::canonicalize(root)?;
    let mut walk = Walk {
        root: &root,
        policy,
        redactor,
        entries: Vec::new(),
        left_out: Vec::new(),
        total: 0,
    };
    walk.directory(&root, "")?;
    for required in &policy.required_paths {
        if !walk.entries.iter().any(|entry| &entry.path == required) {
            return Err(Refusal::RequiredInputDenied(required.clone()));
        }
    }
    let listing: String = walk
        .entries
        .iter()
        .map(|entry| match &entry.kind {
            Kind::File {
                digest, executable, ..
            } => format!("{}\0f\0{}\0{executable}\n", entry.path, digest.as_str()),
            Kind::Link { target } => format!("{}\0l\0{target}\n", entry.path),
        })
        .collect();
    Ok(Staged {
        entries: walk.entries,
        left_out: walk.left_out,
        tree_digest: Digest::of(listing.as_bytes()),
    })
}

pub fn materialize(root: &Path, staged: &Staged, dest: &Path) -> Result<()> {
    let root = fs::canonicalize(root)?;
    fs::create_dir_all(dest)?;
    for entry in &staged.entries {
        let target = dest.join(&entry.path);
        if let Some(parent) = target.parent() {
            fs::create_dir_all(parent)?;
        }
        match &entry.kind {
            Kind::File {
                digest, executable, ..
            } => {
                let bytes = fs::read(root.join(&entry.path))?;
                if Digest::of(&bytes) != *digest {
                    return Err(Refusal::Io(format!(
                        "{} changed while it was being staged",
                        entry.path
                    )));
                }
                fs::write(&target, &bytes)?;
                fs::set_permissions(
                    &target,
                    fs::Permissions::from_mode(if *executable { 0o755 } else { 0o644 }),
                )?;
            }
            Kind::Link { target: points_at } => std::os::unix::fs::symlink(points_at, &target)?,
        }
    }
    Ok(())
}
