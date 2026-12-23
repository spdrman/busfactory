use std::collections::{BTreeMap, HashMap, HashSet};
use std::fs;
use std::os::unix::fs::MetadataExt;
use std::path::{Path, PathBuf};

use busfactory_devq_core::snapshot::{EntryKind, SnapshotManifest};
use serde::{Deserialize, Serialize};

pub const STATE_FILE: &str = ".devq/manifest.json";
pub const SOURCE_DIR: &str = "src";
pub const TARGET_DIR: &str = "target";

#[derive(Serialize, Deserialize)]
struct State {
    manifest: SnapshotManifest,
    stamps: BTreeMap<String, (u64, i64, i64)>,
}

fn stamp(path: &Path) -> Option<(u64, i64, i64)> {
    let meta = fs::symlink_metadata(path).ok()?;
    meta.is_file()
        .then(|| (meta.len(), meta.mtime(), meta.mtime_nsec()))
}

fn io(path: &Path, error: std::io::Error) -> String {
    format!("{}: {error}", path.display())
}

pub fn clear_scratch(work: &Path) -> Result<(), String> {
    let Ok(entries) = fs::read_dir(work) else {
        return Ok(());
    };
    for entry in entries.flatten() {
        let name = entry.file_name();
        if [SOURCE_DIR, TARGET_DIR, ".devq"]
            .iter()
            .any(|kept| name == *kept)
        {
            continue;
        }
        let path = entry.path();
        let removed = if entry.file_type().is_ok_and(|t| t.is_dir()) {
            fs::remove_dir_all(&path)
        } else {
            fs::remove_file(&path)
        };
        removed.map_err(|e| io(&path, e))?;
    }
    Ok(())
}

pub fn sync(staged: &Path, manifest: &SnapshotManifest, work: &Path) -> Result<(), String> {
    let source = work.join(SOURCE_DIR);
    let state_path = work.join(STATE_FILE);
    let previous: Option<State> = fs::read(&state_path)
        .ok()
        .and_then(|bytes| serde_json::from_slice(&bytes).ok());
    if previous.is_none() && source.exists() {
        fs::remove_dir_all(&source).map_err(|e| io(&source, e))?;
    }
    fs::create_dir_all(&source).map_err(|e| io(&source, e))?;
    let paths: HashSet<&str> = manifest.entries.iter().map(|e| e.path.as_str()).collect();
    let mut parents: HashSet<String> = HashSet::new();
    for path in &paths {
        let mut at = *path;
        while let Some((parent, _)) = at.rsplit_once('/') {
            parents.insert(parent.to_string());
            at = parent;
        }
    }
    prune(&source, "", &paths, &parents)?;
    let before: HashMap<&str, &EntryKind> = previous
        .as_ref()
        .map(|p| {
            p.manifest
                .entries
                .iter()
                .map(|e| (e.path.as_str(), &e.kind))
                .collect()
        })
        .unwrap_or_default();
    let stamps = previous.as_ref().map(|p| &p.stamps);
    for entry in &manifest.entries {
        let dest = source.join(&entry.path);
        let unchanged = before.get(entry.path.as_str()) == Some(&&entry.kind)
            && match &entry.kind {
                EntryKind::File { .. } => {
                    stamps.and_then(|s| s.get(&entry.path)).copied() == stamp(&dest)
                        && stamp(&dest).is_some()
                }
                EntryKind::Symlink { target } => {
                    fs::read_link(&dest).is_ok_and(|now| now == Path::new(target))
                }
            };
        if unchanged {
            continue;
        }
        if fs::symlink_metadata(&dest).is_ok() {
            fs::remove_file(&dest).map_err(|e| io(&dest, e))?;
        }
        if let Some(parent) = dest.parent() {
            fs::create_dir_all(parent).map_err(|e| io(parent, e))?;
        }
        let from = staged.join(&entry.path);
        fs::rename(&from, &dest).map_err(|e| io(&from, e))?;
    }
    let stamps = manifest
        .entries
        .iter()
        .filter_map(|e| Some((e.path.clone(), stamp(&source.join(&e.path))?)))
        .collect();
    let state = State {
        manifest: manifest.clone(),
        stamps,
    };
    let bytes = serde_json::to_vec(&state).map_err(|e| e.to_string())?;
    let parent = state_path
        .parent()
        .map(Path::to_path_buf)
        .unwrap_or_default();
    fs::create_dir_all(&parent).map_err(|e| io(&parent, e))?;
    let partial: PathBuf = state_path.with_extension("json.partial");
    fs::write(&partial, bytes).map_err(|e| io(&partial, e))?;
    fs::rename(&partial, &state_path).map_err(|e| io(&state_path, e))
}

fn prune(
    dir: &Path,
    prefix: &str,
    paths: &HashSet<&str>,
    parents: &HashSet<String>,
) -> Result<(), String> {
    for entry in fs::read_dir(dir).map_err(|e| io(dir, e))?.flatten() {
        let name = entry.file_name().to_string_lossy().into_owned();
        let rel = if prefix.is_empty() {
            name
        } else {
            format!("{prefix}/{name}")
        };
        let path = entry.path();
        let is_dir = entry.file_type().is_ok_and(|t| t.is_dir());
        if is_dir && parents.contains(&rel) && !paths.contains(rel.as_str()) {
            prune(&path, &rel, paths, parents)?;
        } else if is_dir {
            fs::remove_dir_all(&path).map_err(|e| io(&path, e))?;
        } else if !paths.contains(rel.as_str()) || parents.contains(&rel) {
            fs::remove_file(&path).map_err(|e| io(&path, e))?;
        }
    }
    Ok(())
}
