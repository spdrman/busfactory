//! Retention (07 section 4): sessions older than `session_retention_days` go, with their hook
//! logs and their index rows, unless `session.json` says `"pinned": true`. The model cache
//! expires after 7 days. Memory is never touched.

use std::fs;
use std::io;
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use crate::config::Persist;

use super::index::Index;
use super::paths::Paths;
use super::session::SessionMeta;

const DAY: Duration = Duration::from_secs(86_400);
pub const LIVE_WINDOW: Duration = Duration::from_secs(3_600);
pub const MAX_CLEAR_SESSIONS: usize = 10;
pub const MAX_CLEAR_BYTES: u64 = 8 << 30;
pub const MODEL_CACHE_TTL: Duration = Duration::from_secs(7 * 86_400);

/// `30d`, `12h` or `2w`.
pub fn parse_age(text: &str) -> Result<Duration, String> {
    let bad = || format!("{text:?} is not an age: use a number and d, h or w (30d)");
    let (digits, unit) = text.split_at(text.len().saturating_sub(1));
    let n: u64 = digits.parse().map_err(|_| bad())?;
    let secs = match unit {
        "h" => 3_600,
        "d" => 86_400,
        "w" => 7 * 86_400,
        _ => return Err(bad()),
    };
    Ok(Duration::from_secs(n.saturating_mul(secs)))
}

/// Removes every unpinned session started more than `older_than` before `now`, and returns
/// their ids. Directories that are not session ids are left alone.
pub fn prune(paths: &Paths, now: SystemTime, older_than: Duration) -> io::Result<Vec<String>> {
    let sessions = paths.state.join("sessions");
    let mut index = open_index(paths)?;
    let mut removed = Vec::new();
    let entries = match fs::read_dir(&sessions) {
        Ok(e) => Some(e),
        Err(e) if e.kind() == io::ErrorKind::NotFound => None,
        Err(e) => return Err(e),
    };
    for entry in entries.into_iter().flatten().flatten() {
        let name = entry.file_name().to_string_lossy().into_owned();
        // A session id is a ULID, so its name says when it started.
        let Some(started) = ulid::Ulid::from_string(&name).ok().map(|u| u.datetime()) else {
            continue;
        };
        let old = now
            .duration_since(started)
            .is_ok_and(|age| age > older_than);
        let pinned = SessionMeta::read(&entry.path()).is_ok_and(|m| m.pinned);
        if !old || pinned {
            continue;
        }
        remove_session(paths, &name, &mut index)?;
        removed.push(name);
    }
    expire_model_cache(paths, now)?;
    removed.sort();
    Ok(removed)
}

fn open_index(paths: &Paths) -> io::Result<Option<Index>> {
    let index_path = paths.data.join("index.sqlite");
    if index_path.is_file() {
        Index::open(&index_path).map(Some)
    } else {
        Ok(None)
    }
}

fn remove_session(paths: &Paths, name: &str, index: &mut Option<Index>) -> io::Result<()> {
    fs::remove_dir_all(paths.state.join("sessions").join(name))?;
    match fs::remove_dir_all(paths.state.join("logs/hooks").join(name)) {
        Err(e) if e.kind() != io::ErrorKind::NotFound => return Err(e),
        _ => {}
    }
    if let Some(i) = index {
        i.forget(name)?;
    }
    Ok(())
}

#[derive(Default)]
pub struct Scratch {
    pub removed: Vec<PathBuf>,
    pub failed: Vec<(PathBuf, io::Error)>,
    pub bytes: u64,
}

fn newest_write(dir: &Path) -> Option<SystemTime> {
    let mut newest = fs::metadata(dir).and_then(|m| m.modified()).ok();
    for entry in fs::read_dir(dir).into_iter().flatten().flatten() {
        let Ok(meta) = entry.metadata() else { continue };
        let at = if meta.is_dir() {
            newest_write(&entry.path())
        } else {
            meta.modified().ok()
        };
        newest = newest.max(at);
    }
    newest
}

fn tree_bytes(dir: &Path) -> u64 {
    let mut total = 0u64;
    for entry in fs::read_dir(dir).into_iter().flatten().flatten() {
        let Ok(meta) = entry.metadata() else { continue };
        total = total.saturating_add(if meta.is_dir() {
            tree_bytes(&entry.path())
        } else {
            meta.len()
        });
    }
    total
}

pub fn free_scratch(paths: &Paths, target: u64, free: impl Fn(&Path) -> Option<u64>) -> Scratch {
    let models = paths.cache.join("models");
    let hooks = paths.state.join("logs/hooks");
    let short = |dir: &Path| free(dir).is_some_and(|f| f < target);
    let real_dir = |path: &Path| fs::symlink_metadata(path).is_ok_and(|m| m.file_type().is_dir());
    let real_file = |path: &Path| fs::symlink_metadata(path).is_ok_and(|m| m.file_type().is_file());
    let mut out = Scratch::default();
    let listed = |dir: &Path| -> Vec<PathBuf> {
        let mut found: Vec<PathBuf> = fs::read_dir(dir)
            .into_iter()
            .flatten()
            .flatten()
            .map(|e| e.path())
            .collect();
        found.sort();
        found
    };
    let mut note = |path: PathBuf, result: io::Result<()>| match result {
        Ok(()) => out.removed.push(path),
        Err(e) if e.kind() == io::ErrorKind::NotFound => {}
        Err(e) => out.failed.push((path, e)),
    };
    if real_dir(&models) {
        for file in listed(&models) {
            let json = file.extension().is_some_and(|x| x == "json");
            if json && real_file(&file) && short(&models) {
                note(file.clone(), fs::remove_file(&file));
            }
        }
    }
    if real_dir(&hooks) {
        for dir in listed(&hooks) {
            let name = dir.file_name().map(|n| n.to_string_lossy().into_owned());
            let ulid = name.is_some_and(|n| ulid::Ulid::from_string(&n).is_ok());
            if ulid && real_dir(&dir) && short(&hooks) {
                note(dir.clone(), fs::remove_dir_all(&dir));
            }
        }
    }
    out
}

pub fn free_sessions(
    paths: &Paths,
    now: SystemTime,
    target: u64,
    keep: Option<&str>,
    free: impl Fn(&Path) -> Option<u64>,
) -> Scratch {
    let sessions = paths.state.join("sessions");
    let mut out = Scratch::default();
    let mut index = open_index(paths).unwrap_or_else(|e| {
        out.failed.push((paths.data.join("index.sqlite"), e));
        None
    });
    let mut candidates: Vec<String> = fs::read_dir(&sessions)
        .into_iter()
        .flatten()
        .flatten()
        .map(|e| e.file_name().to_string_lossy().into_owned())
        .filter(|name| Some(name.as_str()) != keep)
        .filter(|name| {
            ulid::Ulid::from_string(name)
                .is_ok_and(|u| now.duration_since(u.datetime()).is_ok_and(|age| age > DAY))
        })
        .filter(|name| !SessionMeta::read(&sessions.join(name)).is_ok_and(|m| m.pinned))
        .filter(|name| {
            !newest_write(&sessions.join(name)).is_some_and(|at| {
                now.duration_since(at)
                    .map_or(true, |quiet| quiet < LIVE_WINDOW)
            })
        })
        .collect();
    candidates.sort();
    for name in candidates {
        let before = free(&sessions);
        if before.is_none_or(|f| f >= target)
            || out.removed.len() >= MAX_CLEAR_SESSIONS
            || out.bytes >= MAX_CLEAR_BYTES
        {
            break;
        }
        let path = sessions.join(&name);
        let size = tree_bytes(&path);
        match remove_session(paths, &name, &mut index) {
            Ok(()) => {
                out.removed.push(path);
                out.bytes = out.bytes.saturating_add(size);
            }
            Err(e) => out.failed.push((path, e)),
        }
        if free(&sessions) <= before {
            break;
        }
    }
    out
}

pub struct Freed {
    pub scratch: Scratch,
    pub sessions: Scratch,
}

pub fn free_space(
    paths: &Paths,
    persist: &Persist,
    now: SystemTime,
    keep: Option<&str>,
    free: impl Fn(&Path) -> Option<u64>,
) -> Freed {
    let scratch = free_scratch(paths, persist.disk_warn_free, &free);
    let state_short = free(&paths.state).is_some_and(|f| f < persist.disk_clear_free);
    let sessions = if persist.disk_clear && state_short {
        free_sessions(paths, now, persist.disk_clear_target, keep, &free)
    } else {
        Scratch::default()
    };
    Freed { scratch, sessions }
}

/// `cache/models/<provider>.json` files older than 7 days; `account test` writes them again.
fn expire_model_cache(paths: &Paths, now: SystemTime) -> io::Result<()> {
    let Ok(entries) = fs::read_dir(paths.cache.join("models")) else {
        return Ok(());
    };
    for e in entries.flatten() {
        let age = e
            .metadata()?
            .modified()
            .ok()
            .and_then(|m| now.duration_since(m).ok());
        if age.is_some_and(|a| a > MODEL_CACHE_TTL) {
            fs::remove_file(e.path())?;
        }
    }
    Ok(())
}

/// The startup prune: runs `prune` unless the last one was less than a day ago. `None` when
/// it did not run.
pub fn prune_if_due(
    paths: &Paths,
    now: SystemTime,
    older_than: Duration,
) -> io::Result<Option<Vec<String>>> {
    let stamp = paths.state.join("last-prune");
    let last = fs::read_to_string(&stamp)
        .ok()
        .and_then(|t| t.trim().parse::<u64>().ok())
        .map(|s| UNIX_EPOCH + Duration::from_secs(s));
    if last.is_some_and(|l| now.duration_since(l).is_ok_and(|d| d < DAY)) {
        return Ok(None);
    }
    let removed = prune(paths, now, older_than)?;
    let secs = now.duration_since(UNIX_EPOCH).unwrap_or_default().as_secs();
    super::fs::create_private_dir(&paths.state)?;
    super::fs::write_atomic(&stamp, secs.to_string())?;
    Ok(Some(removed))
}

/// Worktrees `isolation: worktree` left behind: `cache/worktrees/<session>/<run>` (07 section 4
/// removes them at run end when clean, so what is here is not).
pub fn worktrees(paths: &Paths, session: &str) -> Vec<PathBuf> {
    let mut found: Vec<PathBuf> = fs::read_dir(paths.cache.join("worktrees").join(session))
        .into_iter()
        .flatten()
        .flatten()
        .map(|e| e.path())
        .collect();
    found.sort();
    found
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ids::SessionId;
    use std::path::Path;

    fn paths(root: &Path) -> Paths {
        Paths {
            config: root.join("c"),
            data: root.join("d"),
            state: root.join("s"),
            cache: root.join("k"),
            config_override: None,
        }
    }

    fn make(p: &Paths, age_days: u64, pinned: bool, now: SystemTime) -> String {
        let at = now - Duration::from_secs(age_days * 86_400);
        let ms = at.duration_since(UNIX_EPOCH).unwrap().as_millis() as u64;
        let id = SessionId(ulid::Ulid::from_parts(ms, 1)).to_string();
        let dir = p.state.join("sessions").join(&id);
        fs::create_dir_all(dir.join("runs")).unwrap();
        let mut m = SessionMeta::new(
            SessionId::new(),
            "2026-01-01T00:00:00.000Z".into(),
            None,
            "/p".into(),
            "lead",
        );
        m.id = id.clone();
        m.pinned = pinned;
        m.write(&dir).unwrap();
        fs::create_dir_all(p.state.join("logs/hooks").join(&id)).unwrap();
        fs::write(
            p.state.join("logs/hooks").join(&id).join("stop-1-0.log"),
            "x",
        )
        .unwrap();
        age_files(&dir, at);
        fs::File::open(&dir).unwrap().set_modified(at).unwrap();
        id
    }

    fn age_files(dir: &Path, at: SystemTime) {
        for entry in fs::read_dir(dir).unwrap().flatten() {
            let path = entry.path();
            if path.is_dir() {
                age_files(&path, at);
            }
            fs::File::open(&path).unwrap().set_modified(at).unwrap();
        }
    }

    fn write_now(p: &Paths, id: &str) {
        fs::write(p.state.join("sessions").join(id).join("frames.jsonl"), "{}").unwrap();
    }

    #[test]
    fn old_unpinned_sessions_go_with_their_hook_logs_and_index_rows() {
        let tmp = tempfile::tempdir().unwrap();
        let p = paths(tmp.path());
        let now = SystemTime::now();
        let old = make(&p, 31, false, now);
        let pinned = make(&p, 90, true, now);
        let fresh = make(&p, 29, false, now);
        let mut idx = Index::open(&p.data.join("index.sqlite")).unwrap();
        idx.rebuild(&p.state.join("sessions")).unwrap();
        assert_eq!(idx.list().unwrap().len(), 3);
        fs::create_dir_all(p.state.join("sessions/not-a-session")).unwrap();

        let gone = prune(&p, now, parse_age("30d").unwrap()).unwrap();
        assert_eq!(gone, std::slice::from_ref(&old));
        assert!(!p.state.join("sessions").join(&old).exists());
        assert!(!p.state.join("logs/hooks").join(&old).exists());
        assert!(p.state.join("sessions").join(&pinned).is_dir());
        assert!(p.state.join("logs/hooks").join(&pinned).is_dir());
        assert!(p.state.join("sessions").join(&fresh).is_dir());
        assert!(p.state.join("sessions/not-a-session").is_dir());
        let ids: Vec<_> = idx
            .list()
            .unwrap()
            .iter()
            .map(|r| r["id"].as_str().unwrap().to_owned())
            .collect();
        assert!(!ids.contains(&old) && ids.len() == 2);
    }

    #[test]
    fn the_startup_prune_runs_once_a_day() {
        let tmp = tempfile::tempdir().unwrap();
        let p = paths(tmp.path());
        let now = SystemTime::now();
        let old = make(&p, 40, false, now);
        let age = Duration::from_secs(30 * 86_400);
        assert_eq!(prune_if_due(&p, now, age).unwrap(), Some(vec![old]));
        let again = make(&p, 40, false, now);
        assert_eq!(
            prune_if_due(&p, now + Duration::from_secs(3_600), age).unwrap(),
            None
        );
        assert!(p.state.join("sessions").join(&again).is_dir());
        let later = now + DAY + Duration::from_secs(1);
        assert_eq!(prune_if_due(&p, later, age).unwrap(), Some(vec![again]));
    }

    #[test]
    fn the_model_cache_expires_after_7_days_and_memory_is_left_alone() {
        let tmp = tempfile::tempdir().unwrap();
        let p = paths(tmp.path());
        fs::create_dir_all(p.cache.join("models")).unwrap();
        fs::write(p.cache.join("models/anthropic.json"), "{}").unwrap();
        fs::create_dir_all(p.data.join("driver-memory/lead")).unwrap();
        fs::write(p.data.join("driver-memory/lead/MEMORY.md"), "keep").unwrap();
        let now = SystemTime::now();
        prune(&p, now + Duration::from_secs(6 * 86_400), DAY).unwrap();
        assert!(p.cache.join("models/anthropic.json").exists());
        prune(&p, now + Duration::from_secs(8 * 86_400), DAY).unwrap();
        assert!(!p.cache.join("models/anthropic.json").exists());
        assert!(p.data.join("driver-memory/lead/MEMORY.md").exists());
    }

    fn session_count(p: &Paths) -> u64 {
        fs::read_dir(p.state.join("sessions")).map_or(0, |d| d.count()) as u64
    }

    fn per_session_room(p: &Paths) -> impl Fn(&Path) -> Option<u64> + '_ {
        move |_| Some(100 * (6 - session_count(p)))
    }

    #[test]
    fn sessions_go_oldest_first_until_the_target_is_met_915() {
        let tmp = tempfile::tempdir().unwrap();
        let p = paths(tmp.path());
        let now = SystemTime::now();
        let newest = make(&p, 2, false, now);
        let oldest = make(&p, 9, false, now);
        let middle = make(&p, 5, false, now);
        let out = free_sessions(&p, now, 500, None, per_session_room(&p));
        assert_eq!(
            out.removed,
            vec![
                p.state.join("sessions").join(&oldest),
                p.state.join("sessions").join(&middle)
            ]
        );
        assert!(p.state.join("sessions").join(&newest).is_dir());
        assert!(out.failed.is_empty());
    }

    #[test]
    fn pinned_young_and_resumed_sessions_stay_even_when_the_target_cannot_be_met_915() {
        let tmp = tempfile::tempdir().unwrap();
        let p = paths(tmp.path());
        let now = SystemTime::now();
        let pinned = make(&p, 90, true, now);
        let young = make(&p, 0, false, now);
        let resumed = make(&p, 40, false, now);
        let old = make(&p, 41, false, now);
        let out = free_sessions(&p, now, u64::MAX, Some(resumed.as_str()), |_| Some(1));
        assert_eq!(out.removed, vec![p.state.join("sessions").join(&old)]);
        for kept in [&pinned, &young, &resumed] {
            assert!(p.state.join("sessions").join(kept).is_dir(), "{kept}");
        }
    }

    #[test]
    fn a_removed_session_takes_its_hook_logs_and_index_row_with_it_915() {
        let tmp = tempfile::tempdir().unwrap();
        let p = paths(tmp.path());
        let now = SystemTime::now();
        let old = make(&p, 9, false, now);
        let kept = make(&p, 0, false, now);
        let mut idx = Index::open(&p.data.join("index.sqlite")).unwrap();
        idx.rebuild(&p.state.join("sessions")).unwrap();
        free_sessions(&p, now, u64::MAX, None, |_| Some(1));
        assert!(!p.state.join("logs/hooks").join(&old).exists());
        assert!(p.state.join("logs/hooks").join(&kept).is_dir());
        let ids: Vec<_> = idx
            .list()
            .unwrap()
            .iter()
            .map(|r| r["id"].as_str().unwrap().to_owned())
            .collect();
        assert_eq!(ids, vec![kept]);
    }

    #[test]
    fn sessions_stay_when_there_is_room_or_the_room_cannot_be_read_915() {
        let tmp = tempfile::tempdir().unwrap();
        let p = paths(tmp.path());
        let now = SystemTime::now();
        make(&p, 9, false, now);
        assert!(free_sessions(&p, now, 100, None, |_| Some(900))
            .removed
            .is_empty());
        assert!(free_sessions(&p, now, u64::MAX, None, |_| None)
            .removed
            .is_empty());
        assert_eq!(session_count(&p), 1);
    }

    #[test]
    fn only_the_hard_floor_brings_sessions_into_it_and_the_switch_turns_it_off_915() {
        let tmp = tempfile::tempdir().unwrap();
        let p = paths(tmp.path());
        let now = SystemTime::now();
        make(&p, 9, false, now);
        let mut persist = crate::config::Persist {
            disk_warn_free: 500,
            disk_clear_free: 200,
            disk_clear_target: 300,
            ..crate::config::Persist::default()
        };
        let above_hard_floor = free_space(&p, &persist, now, None, |_| Some(250));
        assert!(above_hard_floor.sessions.removed.is_empty());
        assert_eq!(session_count(&p), 1);

        persist.disk_clear = false;
        let switched_off = free_space(&p, &persist, now, None, |_| Some(10));
        assert!(switched_off.sessions.removed.is_empty());
        assert_eq!(session_count(&p), 1);

        persist.disk_clear = true;
        let below = free_space(&p, &persist, now, None, |_| Some(10));
        assert_eq!(below.sessions.removed.len(), 1);
        assert_eq!(session_count(&p), 0);
    }

    #[test]
    fn a_session_over_a_day_old_that_is_still_being_written_stays_915() {
        let tmp = tempfile::tempdir().unwrap();
        let p = paths(tmp.path());
        let now = SystemTime::now();
        let live = make(&p, 9, false, now);
        let idle = make(&p, 8, false, now);
        write_now(&p, &live);
        let out = free_sessions(&p, now, u64::MAX, None, per_session_room(&p));
        assert_eq!(out.removed, vec![p.state.join("sessions").join(&idle)]);
        assert!(p.state.join("sessions").join(&live).is_dir());
    }

    #[test]
    fn a_session_written_to_inside_a_subfolder_is_live_too_915() {
        let tmp = tempfile::tempdir().unwrap();
        let p = paths(tmp.path());
        let now = SystemTime::now();
        let live = make(&p, 9, false, now);
        fs::write(
            p.state.join("sessions").join(&live).join("runs/r1.jsonl"),
            "{}",
        )
        .unwrap();
        let out = free_sessions(&p, now, u64::MAX, None, |_| Some(1));
        assert!(out.removed.is_empty());
    }

    #[test]
    fn a_session_that_went_quiet_long_ago_is_no_longer_live_915() {
        let tmp = tempfile::tempdir().unwrap();
        let p = paths(tmp.path());
        let now = SystemTime::now();
        let quiet = make(&p, 9, false, now);
        write_now(&p, &quiet);
        let later = now + LIVE_WINDOW + Duration::from_secs(60);
        let out = free_sessions(&p, later, u64::MAX, None, |_| Some(1));
        assert_eq!(out.removed, vec![p.state.join("sessions").join(&quiet)]);
    }

    #[test]
    fn one_run_removes_at_most_the_session_cap_when_free_space_never_rises_915() {
        let tmp = tempfile::tempdir().unwrap();
        let p = paths(tmp.path());
        let now = SystemTime::now();
        for age in 2..(2 + 3 * MAX_CLEAR_SESSIONS as u64) {
            make(&p, age, false, now);
        }
        let growing = std::cell::Cell::new(0u64);
        let out = free_sessions(&p, now, u64::MAX, None, |_| {
            growing.set(growing.get() + 1);
            Some(growing.get())
        });
        assert_eq!(out.removed.len(), MAX_CLEAR_SESSIONS);
        assert_eq!(session_count(&p), 2 * MAX_CLEAR_SESSIONS as u64);
    }

    #[test]
    fn removal_stops_when_a_deletion_does_not_raise_the_free_space_915() {
        let tmp = tempfile::tempdir().unwrap();
        let p = paths(tmp.path());
        let now = SystemTime::now();
        for age in 2..12 {
            make(&p, age, false, now);
        }
        let out = free_sessions(&p, now, u64::MAX, None, |_| Some(1_000));
        assert_eq!(out.removed.len(), 1);
        assert_eq!(session_count(&p), 9);
    }

    #[test]
    fn removal_stops_once_the_byte_cap_is_reached_and_the_bytes_are_counted_915() {
        let tmp = tempfile::tempdir().unwrap();
        let p = paths(tmp.path());
        let now = SystemTime::now();
        let big = MAX_CLEAR_BYTES / 2 + 1;
        let mut ids = Vec::new();
        for age in [9, 8, 7] {
            let id = make(&p, age, false, now);
            let file =
                fs::File::create(p.state.join("sessions").join(&id).join("big.bin")).unwrap();
            file.set_len(big).unwrap();
            let at = now - Duration::from_secs(age * 86_400);
            file.set_modified(at).unwrap();
            let dir = p.state.join("sessions").join(&id);
            age_files(&dir, at);
            fs::File::open(&dir).unwrap().set_modified(at).unwrap();
            ids.push(id);
        }
        let out = free_sessions(&p, now, u64::MAX, None, per_session_room(&p));
        assert_eq!(out.removed.len(), 2);
        assert!(out.bytes >= 2 * big && out.bytes < 3 * big, "{}", out.bytes);
        assert!(p.state.join("sessions").join(&ids[2]).is_dir());
    }

    #[test]
    fn every_removed_session_is_named_with_its_size_915() {
        let tmp = tempfile::tempdir().unwrap();
        let p = paths(tmp.path());
        let now = SystemTime::now();
        let id = make(&p, 9, false, now);
        let dir = p.state.join("sessions").join(&id);
        fs::write(dir.join("blob"), vec![0u8; 5_000]).unwrap();
        let at = now - Duration::from_secs(9 * 86_400);
        age_files(&dir, at);
        fs::File::open(&dir).unwrap().set_modified(at).unwrap();
        let out = free_sessions(&p, now, u64::MAX, None, |_| Some(1));
        assert_eq!(out.removed, vec![p.state.join("sessions").join(&id)]);
        assert!(out.bytes >= 5_000, "{}", out.bytes);
    }

    fn remaining(p: &Paths) -> u64 {
        let models = fs::read_dir(p.cache.join("models")).map_or(0, |d| d.count());
        let logs = fs::read_dir(p.state.join("logs/hooks")).map_or(0, |d| d.count());
        (models + logs) as u64
    }

    fn scratch_rig() -> (tempfile::TempDir, Paths, Vec<String>) {
        let tmp = tempfile::tempdir().unwrap();
        let p = paths(tmp.path());
        let now = SystemTime::now();
        let ids = vec![
            make(&p, 5, false, now),
            make(&p, 3, false, now),
            make(&p, 1, false, now),
        ];
        fs::create_dir_all(p.cache.join("models")).unwrap();
        fs::write(p.cache.join("models/anthropic.json"), "{}").unwrap();
        fs::create_dir_all(p.data.join("driver-memory/lead")).unwrap();
        fs::write(p.data.join("driver-memory/lead/MEMORY.md"), "keep").unwrap();
        (tmp, p, ids)
    }

    #[test]
    fn scratch_goes_model_cache_first_then_hook_logs_oldest_first_until_the_target_915() {
        let (_tmp, p, ids) = scratch_rig();
        let free = |_: &Path| Some(1_000 - 100 * remaining(&p));
        let gone = free_scratch(&p, 800, free).removed;
        assert_eq!(
            gone,
            [
                p.cache.join("models/anthropic.json"),
                p.state.join("logs/hooks").join(&ids[0])
            ]
        );
        assert!(!p.cache.join("models/anthropic.json").exists());
        assert!(!p.state.join("logs/hooks").join(&ids[0]).exists());
        assert!(p.state.join("logs/hooks").join(&ids[1]).is_dir());
        assert!(p.state.join("logs/hooks").join(&ids[2]).is_dir());
    }

    #[test]
    fn scratch_is_left_alone_when_the_disk_is_already_above_the_target_915() {
        let (_tmp, p, ids) = scratch_rig();
        let gone = free_scratch(&p, 500, |_| Some(900)).removed;
        assert!(gone.is_empty());
        assert!(p.cache.join("models/anthropic.json").exists());
        assert!(p.state.join("logs/hooks").join(&ids[0]).is_dir());
    }

    #[test]
    fn scratch_never_reaches_sessions_or_memory_even_when_the_target_cannot_be_met_915() {
        let (_tmp, p, ids) = scratch_rig();
        let gone = free_scratch(&p, u64::MAX, |_| Some(1)).removed;
        assert_eq!(gone.len(), 4);
        for id in &ids {
            assert!(!p.state.join("logs/hooks").join(id).exists());
            assert!(p.state.join("sessions").join(id).is_dir());
        }
        assert!(p.data.join("driver-memory/lead/MEMORY.md").exists());
    }

    #[test]
    fn scratch_stays_when_the_free_space_cannot_be_read_915() {
        let (_tmp, p, ids) = scratch_rig();
        assert!(free_scratch(&p, u64::MAX, |_| None).removed.is_empty());
        assert!(p.state.join("logs/hooks").join(&ids[0]).is_dir());
    }

    fn review_rig() -> (tempfile::TempDir, Paths, PathBuf) {
        let tmp = tempfile::tempdir().unwrap();
        let p = paths(&tmp.path().join("home"));
        let outside = tmp.path().join("outside");
        fs::create_dir_all(&outside).unwrap();
        (tmp, p, outside)
    }

    fn drain(p: &Paths) -> Scratch {
        free_scratch(p, u64::MAX, |_| Some(1))
    }

    #[test]
    fn a_symlinked_models_dir_keeps_the_files_it_points_at_915() {
        let (_tmp, p, outside) = review_rig();
        fs::write(outside.join("precious.json"), "keep").unwrap();
        fs::create_dir_all(&p.cache).unwrap();
        std::os::unix::fs::symlink(&outside, p.cache.join("models")).unwrap();
        let out = drain(&p);
        assert!(outside.join("precious.json").exists(), "{:?}", out.removed);
        assert!(out.removed.is_empty());
    }

    #[test]
    fn a_symlinked_hook_logs_dir_keeps_the_ulid_dirs_it_points_at_915() {
        let (_tmp, p, outside) = review_rig();
        let id = ulid::Ulid::new().to_string();
        fs::create_dir_all(outside.join(&id)).unwrap();
        fs::write(outside.join(&id).join("precious.txt"), "keep").unwrap();
        fs::create_dir_all(p.state.join("logs")).unwrap();
        std::os::unix::fs::symlink(&outside, p.state.join("logs/hooks")).unwrap();
        let out = drain(&p);
        assert!(outside.join(&id).join("precious.txt").exists());
        assert!(out.removed.is_empty());
    }

    #[test]
    fn a_ulid_symlink_in_hook_logs_is_left_and_so_is_its_target_915() {
        let (_tmp, p, outside) = review_rig();
        let target = outside.join("victim");
        fs::create_dir_all(&target).unwrap();
        fs::write(target.join("precious.txt"), "keep").unwrap();
        let hooks = p.state.join("logs/hooks");
        fs::create_dir_all(&hooks).unwrap();
        let id = ulid::Ulid::new().to_string();
        std::os::unix::fs::symlink(&target, hooks.join(&id)).unwrap();
        let out = drain(&p);
        assert!(target.join("precious.txt").exists());
        assert!(fs::symlink_metadata(hooks.join(&id)).is_ok());
        assert!(out.removed.is_empty());
    }

    #[test]
    fn a_symlinked_json_in_models_is_left_and_so_is_its_target_915() {
        let (_tmp, p, outside) = review_rig();
        fs::write(outside.join("precious.json"), "keep").unwrap();
        fs::create_dir_all(p.cache.join("models")).unwrap();
        let link = p.cache.join("models/anthropic.json");
        std::os::unix::fs::symlink(outside.join("precious.json"), &link).unwrap();
        let out = drain(&p);
        assert!(outside.join("precious.json").exists());
        assert!(fs::symlink_metadata(&link).is_ok());
        assert!(out.removed.is_empty());
    }

    #[test]
    fn only_json_files_go_from_models_915() {
        let (_tmp, p, _outside) = review_rig();
        fs::create_dir_all(p.cache.join("models/stray")).unwrap();
        fs::write(p.cache.join("models/notes.txt"), "keep").unwrap();
        fs::write(p.cache.join("models/openai.json"), "{}").unwrap();
        let out = drain(&p);
        assert_eq!(out.removed, [p.cache.join("models/openai.json")]);
        assert!(p.cache.join("models/stray").is_dir());
        assert!(p.cache.join("models/notes.txt").is_file());
    }

    #[test]
    fn a_stray_dir_in_models_does_not_stop_the_hook_logs_915() {
        let (_tmp, p, _outside) = review_rig();
        fs::create_dir_all(p.cache.join("models/stray")).unwrap();
        let id = ulid::Ulid::new().to_string();
        fs::create_dir_all(p.state.join("logs/hooks").join(&id)).unwrap();
        let out = drain(&p);
        assert!(out.failed.is_empty(), "{:?}", out.failed);
        assert_eq!(out.removed, [p.state.join("logs/hooks").join(&id)]);
    }

    #[test]
    fn a_ulid_named_file_in_hook_logs_is_left_and_the_next_dir_still_goes_915() {
        let (_tmp, p, _outside) = review_rig();
        let hooks = p.state.join("logs/hooks");
        fs::create_dir_all(&hooks).unwrap();
        let file = ulid::Ulid::from_parts(1, 1).to_string();
        let dir = ulid::Ulid::from_parts(2, 1).to_string();
        fs::write(hooks.join(&file), "file").unwrap();
        fs::create_dir_all(hooks.join(&dir)).unwrap();
        let out = drain(&p);
        assert!(out.failed.is_empty(), "{:?}", out.failed);
        assert!(hooks.join(&file).is_file());
        assert!(!hooks.join(&dir).exists());
        assert_eq!(out.removed, [hooks.join(&dir)]);
    }

    #[test]
    fn non_ulid_entries_in_hook_logs_stay_915() {
        let (_tmp, p, _outside) = review_rig();
        let hooks = p.state.join("logs/hooks");
        fs::create_dir_all(hooks.join("keep-dir")).unwrap();
        fs::write(hooks.join("notes.txt"), "keep").unwrap();
        let out = drain(&p);
        assert!(out.removed.is_empty());
        assert!(hooks.join("keep-dir").is_dir());
        assert!(hooks.join("notes.txt").is_file());
    }

    #[test]
    fn only_the_scratch_on_a_short_volume_goes_915() {
        let (_tmp, p, _outside) = review_rig();
        fs::create_dir_all(p.cache.join("models")).unwrap();
        fs::write(p.cache.join("models/anthropic.json"), "{}").unwrap();
        let id = ulid::Ulid::new().to_string();
        fs::create_dir_all(p.state.join("logs/hooks").join(&id)).unwrap();
        let models = p.cache.join("models");
        let out = free_scratch(&p, 100, |dir| Some(if dir == models { 1 } else { 1_000 }));
        assert_eq!(out.removed, [p.cache.join("models/anthropic.json")]);
        assert!(p.state.join("logs/hooks").join(&id).is_dir());
        let hooks = p.state.join("logs/hooks");
        fs::write(p.cache.join("models/anthropic.json"), "{}").unwrap();
        let out = free_scratch(&p, 100, |dir| Some(if dir == hooks { 1 } else { 1_000 }));
        assert_eq!(out.removed, [p.state.join("logs/hooks").join(&id)]);
        assert!(p.cache.join("models/anthropic.json").is_file());
    }

    #[test]
    fn ages_parse_and_garbage_does_not() {
        assert_eq!(parse_age("30d").unwrap(), Duration::from_secs(30 * 86_400));
        assert_eq!(parse_age("12h").unwrap(), Duration::from_secs(12 * 3_600));
        assert_eq!(parse_age("2w").unwrap(), Duration::from_secs(14 * 86_400));
        assert!(parse_age("soon").is_err() && parse_age("d").is_err() && parse_age("").is_err());
    }

    #[test]
    fn leftover_worktrees_are_listed_per_session() {
        let tmp = tempfile::tempdir().unwrap();
        let p = paths(tmp.path());
        fs::create_dir_all(p.cache.join("worktrees/S1/R2")).unwrap();
        fs::create_dir_all(p.cache.join("worktrees/S1/R1")).unwrap();
        assert_eq!(
            worktrees(&p, "S1"),
            [
                p.cache.join("worktrees/S1/R1"),
                p.cache.join("worktrees/S1/R2")
            ]
        );
        assert!(worktrees(&p, "S2").is_empty());
    }
}
