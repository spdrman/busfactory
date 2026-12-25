use std::collections::{BTreeMap, HashMap, HashSet};
use std::fs;
use std::os::unix::fs::MetadataExt;
use std::path::{Path, PathBuf};

use busfactory_depot_core::luggage::{EntryKind, LuggageManifest};
use busfactory_depot_core::report::{KeepReport, KeepStart};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

pub const STATE_FILE: &str = ".depot/manifest.json";
pub const SOURCE_DIR: &str = "src";
pub const TARGET_DIR: &str = "target";
const MARKER_FILE: &str = ".depot/state.json";
const REPAIR_DEPTH: usize = 3;

pub struct Settings {
    pub trip: String,
    pub key: String,
    pub image: String,
    pub generation: u32,
    pub dirty: bool,
    pub strikes: u32,
    pub reset: bool,
}

impl Settings {
    pub fn from_env(trip: &str) -> Self {
        let var = |name: &str| std::env::var(name).unwrap_or_default();
        let number = |name: &str| var(name).parse().unwrap_or(0);
        Self {
            trip: trip.to_string(),
            key: var("DEPOT_KEEP_KEY"),
            image: var("DEPOT_KEEP_IMAGE"),
            generation: number("DEPOT_KEEP_GENERATION").max(1),
            dirty: std::env::var_os("DEPOT_KEEP_DIRTY").is_some(),
            strikes: number("DEPOT_KEEP_STRIKES"),
            reset: std::env::var_os("DEPOT_KEEP_RESET").is_some(),
        }
    }
}

#[derive(Serialize, Deserialize)]
struct Marker {
    state: String,
    generation: u32,
    image: String,
    key: String,
    trip: String,
    strikes: u32,
}

fn read_marker(work: &Path) -> Option<Marker> {
    let bytes = fs::read(work.join(MARKER_FILE)).ok()?;
    serde_json::from_slice(&bytes).ok()
}

fn write_marker(work: &Path, marker: &Marker) -> Result<(), String> {
    let path = work.join(MARKER_FILE);
    let parent = path.parent().map(Path::to_path_buf).unwrap_or_default();
    fs::create_dir_all(&parent).map_err(|e| io(&parent, e))?;
    let partial = path.with_extension("json.partial");
    let bytes = serde_json::to_vec(marker).map_err(|e| e.to_string())?;
    fs::write(&partial, bytes).map_err(|e| io(&partial, e))?;
    fs::rename(&partial, &path).map_err(|e| io(&path, e))
}

fn drop_incremental_state(dir: &Path, depth: usize) {
    let Ok(entries) = fs::read_dir(dir) else {
        return;
    };
    for entry in entries.flatten() {
        let path = entry.path();
        let is_dir = entry.file_type().is_ok_and(|t| t.is_dir());
        if is_dir && entry.file_name() == "incremental" {
            let _ = fs::remove_dir_all(&path);
        } else if is_dir && depth < REPAIR_DEPTH {
            drop_incremental_state(&path, depth + 1);
        } else if !is_dir && entry.file_name() == ".cargo-lock" {
            let _ = fs::remove_file(&path);
        }
    }
}

pub fn begin(work: &Path, settings: &Settings) -> Result<KeepReport, String> {
    let target = work.join(TARGET_DIR);
    let marker = read_marker(work);
    let busy = marker.as_ref().is_some_and(|m| m.state != "clean");
    let (start, generation, strikes) = match &marker {
        None => (KeepStart::Cold, settings.generation, 0),
        Some(m) if settings.reset || m.image != settings.image => (
            KeepStart::Wiped,
            m.generation.max(settings.generation) + 1,
            0,
        ),
        Some(m) if settings.dirty || busy => {
            if settings.strikes >= 2 || (busy && m.strikes >= 1) {
                (
                    KeepStart::Wiped,
                    m.generation.max(settings.generation) + 1,
                    0,
                )
            } else {
                (KeepStart::Repaired, m.generation, m.strikes + 1)
            }
        }
        Some(m) => (KeepStart::Warm, m.generation, 0),
    };
    match start {
        KeepStart::Wiped => {
            if target.exists() {
                fs::remove_dir_all(&target).map_err(|e| io(&target, e))?;
            }
        }
        KeepStart::Repaired => drop_incremental_state(&target, 0),
        KeepStart::Cold | KeepStart::Warm => {}
    }
    fs::create_dir_all(&target).map_err(|e| io(&target, e))?;
    write_marker(
        work,
        &Marker {
            state: "busy".into(),
            generation,
            image: settings.image.clone(),
            key: settings.key.clone(),
            trip: settings.trip.clone(),
            strikes,
        },
    )?;
    Ok(KeepReport {
        start,
        generation,
        bytes: 0,
    })
}

fn size_of(dir: &Path) -> u64 {
    let Ok(entries) = fs::read_dir(dir) else {
        return 0;
    };
    entries
        .flatten()
        .map(|entry| match entry.file_type() {
            Ok(kind) if kind.is_dir() => size_of(&entry.path()),
            Ok(kind) if kind.is_file() => entry.metadata().map_or(0, |m| m.len()),
            _ => 0,
        })
        .sum()
}

pub fn end(work: &Path, clean: bool) -> Result<u64, String> {
    let Some(mut marker) = read_marker(work) else {
        return Ok(0);
    };
    if clean {
        marker.state = "clean".into();
        marker.strikes = 0;
    } else {
        marker.state = "dirty".into();
    }
    write_marker(work, &marker)?;
    Ok(size_of(work))
}

#[derive(Serialize, Deserialize)]
struct State {
    manifest: LuggageManifest,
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
        if [SOURCE_DIR, TARGET_DIR, ".depot"]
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

pub fn sync(staged: &Path, manifest: &LuggageManifest, work: &Path) -> Result<(), String> {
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
    let racy_from = fs::metadata(&state_path).map_or(i64::MIN, |m| m.mtime() - 1);
    for entry in &manifest.entries {
        let dest = source.join(&entry.path);
        let unchanged = before.get(entry.path.as_str()) == Some(&&entry.kind)
            && match &entry.kind {
                EntryKind::File { sha256, .. } => {
                    let kept = stamps.and_then(|s| s.get(&entry.path)).copied();
                    kept.is_some()
                        && kept == stamp(&dest)
                        && (kept.is_some_and(|(_, secs, _)| secs < racy_from)
                            || fs::read(&dest).is_ok_and(|bytes| {
                                format!("{:x}", Sha256::digest(bytes)) == *sha256
                            }))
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
