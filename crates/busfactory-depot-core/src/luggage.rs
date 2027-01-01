//! What a source luggage is, and the rules a manifest has to satisfy before anybody packs, stores
//! or extracts it. [`pack`] builds one from a worktree, [`unpack`] verifies and extracts it (#415).

mod objects;
mod pack;
mod unpack;

pub use objects::{plan, verify, Segment};
pub use pack::{pack, PackOptions, Packed};
pub use unpack::unpack;

use std::collections::{BTreeMap, VecDeque};

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

use crate::error::{DepotError, ErrorCode};

pub const MANIFEST_VERSION: u32 = 1;
/// Linux's `PATH_MAX`, for a path or a link target.
pub const MAX_PATH_BYTES: usize = 4096;
const MAX_NAME_BYTES: usize = 255;

/// The quotas of one luggage.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct LuggageLimits {
    /// Sum of the file sizes before compression.
    pub max_bytes: u64,
    pub max_entries: usize,
}

impl Default for LuggageLimits {
    fn default() -> Self {
        Self {
            max_bytes: 1 << 30,
            max_entries: 100_000,
        }
    }
}

fn invalid(message: impl Into<String>) -> DepotError {
    DepotError::new(ErrorCode::LuggageInvalid, message)
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum EntryKind {
    File {
        size: u64,
        sha256: String,
        executable: bool,
    },
    /// Relative, and resolving inside the luggage.
    Symlink { target: String },
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct ManifestEntry {
    /// Relative, `/` separated.
    pub path: String,
    #[serde(flatten)]
    pub kind: EntryKind,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct LuggageManifest {
    pub version: u32,
    /// Sorted by path, so equal trees give equal digests.
    pub entries: Vec<ManifestEntry>,
}

impl LuggageManifest {
    pub fn new(mut entries: Vec<ManifestEntry>) -> Self {
        entries.sort_by(|a, b| a.path.cmp(&b.path));
        Self {
            version: MANIFEST_VERSION,
            entries,
        }
    }

    /// The content address: sha256 over the manifest's JSON, as 64 hex digits.
    pub fn digest(&self) -> String {
        let json = serde_json::to_vec(self).unwrap_or_default();
        Sha256::digest(&json)
            .iter()
            .map(|b| format!("{b:02x}"))
            .collect()
    }

    /// Everything that can be refused without reading file contents: the version, the quotas,
    /// unsafe or colliding paths, entries below a file or a link, and links that leave the tree.
    pub fn check(&self, limits: &LuggageLimits) -> Result<(), DepotError> {
        if self.version != MANIFEST_VERSION {
            return Err(invalid(format!(
                "manifest version {} is not supported",
                self.version
            )));
        }
        if self.total_bytes() > limits.max_bytes {
            return Err(DepotError::new(
                ErrorCode::PayloadTooLarge,
                format!(
                    "the luggage is {} bytes in {} files, over limits.max_luggage ({} bytes)",
                    self.total_bytes(),
                    self.file_count(),
                    limits.max_bytes
                ),
            ));
        }
        if self.entries.len() > limits.max_entries {
            return Err(DepotError::new(
                ErrorCode::PayloadTooLarge,
                format!(
                    "the luggage has {} entries, over the built-in limit of {} entries",
                    self.entries.len(),
                    limits.max_entries
                ),
            ));
        }
        // Lower case spelling of every path and parent directory -> (its spelling, whether it is a
        // directory). Two spellings of one name would collide on a case-insensitive disk.
        let mut seen: BTreeMap<String, (&str, bool)> = BTreeMap::new();
        let mut links: BTreeMap<String, &str> = BTreeMap::new();
        let mut previous = None;
        for entry in &self.entries {
            let path = entry.path.as_str();
            let safe = path.len() <= MAX_PATH_BYTES
                && !path.contains(['\\', '\0'])
                && path.split('/').all(|part| {
                    !matches!(part, "" | "." | "..")
                        && !part.eq_ignore_ascii_case(".git")
                        && part.len() <= MAX_NAME_BYTES
                });
            if !safe {
                return Err(invalid(format!("{path:?} is not a safe relative path")));
            }
            if previous.is_some_and(|p| p >= path) {
                return Err(invalid(format!("{path:?} is repeated or out of order")));
            }
            previous = Some(path);
            let parents = path.match_indices('/').map(|(i, _)| (&path[..i], true));
            for (name, is_dir) in parents.chain([(path, false)]) {
                if let Some((other, other_is_dir)) =
                    seen.insert(name.to_lowercase(), (name, is_dir))
                {
                    if other != name {
                        return Err(invalid(format!(
                            "{other:?} and {name:?} differ only in case"
                        )));
                    }
                    if !(is_dir && other_is_dir) {
                        return Err(invalid(format!(
                            "{name:?} is both an entry and the parent of one"
                        )));
                    }
                }
            }
            match &entry.kind {
                EntryKind::File { sha256, .. } if !is_digest(sha256) => {
                    return Err(invalid(format!("{path:?} has no sha256")));
                }
                EntryKind::File { .. } => {}
                EntryKind::Symlink { target } => {
                    links.insert(path.to_lowercase(), target);
                }
            }
        }
        for entry in &self.entries {
            if let EntryKind::Symlink { target } = &entry.kind {
                if !stays_inside(&links, &entry.path, target) {
                    return Err(invalid(format!(
                        "symlink {:?} -> {target:?} leaves the workspace (or loops)",
                        entry.path
                    )));
                }
            }
        }
        Ok(())
    }

    pub fn file_count(&self) -> usize {
        self.entries
            .iter()
            .filter(|e| matches!(e.kind, EntryKind::File { .. }))
            .count()
    }

    pub fn total_bytes(&self) -> u64 {
        self.entries
            .iter()
            .map(|e| match &e.kind {
                EntryKind::File { size, .. } => *size,
                EntryKind::Symlink { .. } => 0,
            })
            .fold(0, u64::saturating_add)
    }
}

/// Resolves a link the way the kernel would, through the other links of the manifest, and says
/// whether every step stays under the root. A text-only check is not enough: with `d/up -> ..`,
/// the target `d/up/..` reads as `d` and resolves to the root's parent.
fn stays_inside(links: &BTreeMap<String, &str>, path: &str, target: &str) -> bool {
    let mut at: Vec<&str> = path.split('/').collect();
    at.pop();
    if target.is_empty()
        || target.len() > MAX_PATH_BYTES
        || target.starts_with('/')
        || target.contains(['\\', '\0'])
    {
        return false;
    }
    let mut todo: VecDeque<&str> = target.split('/').collect();
    let mut hops = 0;
    while let Some(part) = todo.pop_front() {
        match part {
            "" | "." => {}
            ".." => {
                if at.pop().is_none() {
                    return false;
                }
            }
            name if name.eq_ignore_ascii_case(".git") => return false,
            name => {
                at.push(name);
                if let Some(next) = links.get(&at.join("/").to_lowercase()) {
                    hops += 1;
                    if hops > 40 || next.starts_with('/') {
                        return false;
                    }
                    at.pop();
                    for part in next.split('/').rev() {
                        todo.push_front(part);
                    }
                }
            }
        }
    }
    true
}

/// 64 lower case hex digits.
pub fn is_digest(s: &str) -> bool {
    s.len() == 64
        && s.bytes()
            .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
}
