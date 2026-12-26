use std::path::{Path, PathBuf};

use busfactory_depot_core::config::{discover, DepotConfig};
use busfactory_depot_core::outcome::exit;
use busfactory_depot_core::{DepotError, ErrorCode, PassengerState};
use rusqlite::Connection;

use crate::store;

const BLOB_DIRS: [&str; 4] = ["luggage", "parcels", "staging", "logs"];
const JOURNAL_FILES: [&str; 3] = ["journal.sqlite", "journal.sqlite-wal", "journal.sqlite-shm"];

#[derive(Debug)]
pub struct Moved {
    pub passengers: u64,
    pub trips: u64,
}

fn fail(message: impl Into<String>) -> DepotError {
    DepotError::new(ErrorCode::InvalidConfig, message)
}

fn io(what: &str, e: impl std::fmt::Display) -> DepotError {
    fail(format!("{what}: {e}"))
}

fn count(db: &Connection, table: &str) -> Result<u64, DepotError> {
    db.query_row(&format!("SELECT COUNT(*) FROM {table}"), [], |r| {
        r.get::<_, i64>(0)
    })
    .map(|n| u64::try_from(n).unwrap_or(0))
    .map_err(|e| io("journal", e))
}

fn require_empty(dir: &Path) -> Result<(), DepotError> {
    let occupied = std::fs::read_dir(dir).is_ok_and(|mut entries| entries.next().is_some());
    if occupied {
        return Err(fail(format!(
            "{} is not empty, move to a directory that holds nothing",
            dir.display()
        )));
    }
    Ok(())
}

fn copy_tree(from: &Path, to: &Path) -> Result<(), DepotError> {
    std::fs::create_dir_all(to).map_err(|e| io(&to.display().to_string(), e))?;
    for entry in std::fs::read_dir(from).map_err(|e| io(&from.display().to_string(), e))? {
        let entry = entry.map_err(|e| io(&from.display().to_string(), e))?;
        let target = to.join(entry.file_name());
        let kind = entry
            .file_type()
            .map_err(|e| io(&from.display().to_string(), e))?;
        if kind.is_dir() {
            copy_tree(&entry.path(), &target)?;
        } else if kind.is_file() {
            let wrote = std::fs::copy(entry.path(), &target)
                .map_err(|e| io(&target.display().to_string(), e))?;
            let had = entry
                .metadata()
                .map_err(|e| io(&from.display().to_string(), e))?
                .len();
            if wrote != had {
                return Err(fail(format!(
                    "{}: copied {wrote} bytes, the source has {had}",
                    target.display()
                )));
            }
        }
    }
    Ok(())
}

fn sync_tree(path: &Path) -> Result<(), DepotError> {
    let what = path.display().to_string();
    if path.is_dir() {
        for entry in std::fs::read_dir(path).map_err(|e| io(&what, e))? {
            sync_tree(&entry.map_err(|e| io(&what, e))?.path())?;
        }
    }
    std::fs::File::open(path)
        .and_then(|f| f.sync_all())
        .map_err(|e| io(&what, e))
}

enum BlobSetting<'a> {
    Keep,
    Remove,
    Set(&'a Path),
}

fn point_config(config: &Path, state_dir: &Path, blob_dir: BlobSetting) -> Result<(), DepotError> {
    let text = std::fs::read_to_string(config).map_err(|e| io(&config.display().to_string(), e))?;
    let mut doc: toml_edit::DocumentMut = text.parse().map_err(|e| io("config", e))?;
    let server = doc
        .entry("server")
        .or_insert_with(|| toml_edit::Item::Table(toml_edit::Table::new()))
        .as_table_mut()
        .ok_or_else(|| fail("server is not a table"))?;
    server["state_dir"] = toml_edit::value(state_dir.to_string_lossy().as_ref());
    match blob_dir {
        BlobSetting::Keep => {}
        BlobSetting::Remove => {
            server.remove("blob_dir");
        }
        BlobSetting::Set(path) => {
            server["blob_dir"] = toml_edit::value(path.to_string_lossy().as_ref())
        }
    }
    let written = doc.to_string();
    DepotConfig::parse(&written)?;
    let staged = config.with_extension("toml.moving");
    let what = staged.display().to_string();
    std::fs::File::create(&staged)
        .and_then(|mut f| {
            std::io::Write::write_all(&mut f, written.as_bytes())?;
            f.sync_all()
        })
        .map_err(|e| io(&what, e))?;
    std::fs::rename(&staged, config).map_err(|e| io(&config.display().to_string(), e))
}

pub fn move_state(
    config_path: &Path,
    to: &Path,
    blobs: Option<&Path>,
    now_ms: u64,
    actor: &str,
) -> Result<Moved, DepotError> {
    move_state_with(config_path, to, blobs, now_ms, actor, &|dir| {
        std::fs::File::open(dir).and_then(|d| d.sync_all())
    })
}

fn move_state_with(
    config_path: &Path,
    to: &Path,
    blobs: Option<&Path>,
    now_ms: u64,
    actor: &str,
    sync_dir: &dyn Fn(&Path) -> std::io::Result<()>,
) -> Result<Moved, DepotError> {
    let config = DepotConfig::load(Some(config_path))?;
    let old_state = config.server.state_dir.clone();
    let old_blobs = config.server.blob_dir().to_path_buf();
    let to = std::path::absolute(to).map_err(|e| io("--to", e))?;
    let new_blobs = blobs
        .map(|blobs| std::path::absolute(blobs).map_err(|e| io("--blobs", e)))
        .transpose()?;
    let inside = old_blobs.starts_with(&old_state);
    let moves_blobs = new_blobs.is_some() || config.server.blob_dir.is_none() || inside;
    let blob_target = match (&new_blobs, inside) {
        (Some(blobs), _) => blobs.clone(),
        (None, true) => to.join(old_blobs.strip_prefix(&old_state).unwrap_or(Path::new(""))),
        (None, false) => to.clone(),
    };
    let blob_setting = match (&new_blobs, inside, config.server.blob_dir.is_some()) {
        (Some(blobs), _, _) => BlobSetting::Set(blobs),
        (None, true, true) if blob_target == to => BlobSetting::Remove,
        (None, true, true) => BlobSetting::Set(&blob_target),
        _ => BlobSetting::Keep,
    };

    let _guard = {
        let lock = old_state.join("coordinator.lock");
        let file = std::fs::OpenOptions::new()
            .create(true)
            .truncate(false)
            .write(true)
            .open(&lock)
            .map_err(|e| io(&lock.display().to_string(), e))?;
        file.try_lock().map_err(|e| {
            fail(format!(
                "a coordinator is running on {} ({} is held: {e}), stop it first",
                old_state.display(),
                lock.display()
            ))
        })?;
        file
    };

    let journal = old_state.join("journal.sqlite");
    let source = Connection::open_with_flags(&journal, rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY)
        .map_err(|e| io(&journal.display().to_string(), e))?;
    source
        .busy_timeout(std::time::Duration::from_secs(30))
        .map_err(|e| io("journal", e))?;
    let live: Vec<String> = PassengerState::ALL
        .iter()
        .filter(|state| !state.is_terminal())
        .map(|state| format!("'{}'", state.as_str()))
        .collect();
    let running: i64 = source
        .query_row(
            &format!(
                "SELECT COUNT(*) FROM trips WHERE gone = 0 AND state IN ({})",
                live.join(",")
            ),
            [],
            |r| r.get(0),
        )
        .map_err(|e| io("journal", e))?;
    if running > 0 {
        return Err(fail(format!(
            "{running} trip(s) are still running or waiting, wait for them to finish and stop the coordinator first"
        )));
    }
    require_empty(&to)?;
    if moves_blobs && blob_target != to && !blob_target.starts_with(&to) {
        require_empty(&blob_target)?;
    }
    let fleet: String = source
        .query_row("SELECT value FROM meta WHERE key = 'fleet'", [], |r| {
            r.get(0)
        })
        .map_err(|e| io("journal", e))?;
    let (passengers, trips) = (count(&source, "passengers")?, count(&source, "trips")?);

    let targets: Vec<(PathBuf, bool)> = [
        Some(&to),
        (moves_blobs && !blob_target.starts_with(&to)).then_some(&blob_target),
    ]
    .into_iter()
    .flatten()
    .map(|dir| (dir.clone(), dir.exists()))
    .collect();
    let copied = (|| {
        std::fs::create_dir_all(&to).map_err(|e| io(&to.display().to_string(), e))?;
        source
            .execute(
                "VACUUM INTO ?1",
                [to.join("journal.sqlite").to_string_lossy().as_ref()],
            )
            .map_err(|e| io("journal copy", e))?;
        for entry in
            std::fs::read_dir(&old_state).map_err(|e| io(&old_state.display().to_string(), e))?
        {
            let entry = entry.map_err(|e| io(&old_state.display().to_string(), e))?;
            let name = entry.file_name().to_string_lossy().into_owned();
            let holds_blobs = moves_blobs && old_blobs.starts_with(entry.path());
            if JOURNAL_FILES.contains(&name.as_str())
                || BLOB_DIRS.contains(&name.as_str())
                || holds_blobs
            {
                continue;
            }
            let target = to.join(&name);
            let kind = entry.file_type().map_err(|e| io(&name, e))?;
            if kind.is_dir() {
                copy_tree(&entry.path(), &target)?;
            } else if kind.is_file() {
                std::fs::copy(entry.path(), &target).map_err(|e| io(&name, e))?;
            }
        }
        if moves_blobs {
            for sub in BLOB_DIRS {
                let from = old_blobs.join(sub);
                if from.is_dir() {
                    copy_tree(&from, &blob_target.join(sub))?;
                }
            }
        }
        sync_tree(&to)?;
        if !blob_target.starts_with(&to) && moves_blobs {
            sync_tree(&blob_target)?;
        }
        let db = store::open(&to.join("journal.sqlite"), &fleet)?;
        let (copied_passengers, copied_trips) = (count(&db, "passengers")?, count(&db, "trips")?);
        if (copied_passengers, copied_trips) != (passengers, trips) {
            return Err(fail(format!(
                "the copy holds {copied_passengers} passengers and {copied_trips} trips, the journal had {passengers} and {trips}"
            )));
        }
        crate::audit::record(
            &db,
            now_ms,
            actor,
            "state-move",
            &to.display().to_string(),
            serde_json::json!({
                "from": old_state.display().to_string(),
                "to": to.display().to_string(),
                "blobs": moves_blobs.then(|| blob_target.display().to_string()),
                "passengers": passengers,
                "trips": trips,
            }),
        )?;
        db.pragma_update(None, "wal_checkpoint", "TRUNCATE")
            .map_err(|e| io("journal", e))?;
        drop(db);
        sync_tree(&to)?;
        point_config(config_path, &to, blob_setting)
    })();
    if let Err(e) = copied {
        for (dir, existed) in &targets {
            if !existed {
                let _ = std::fs::remove_dir_all(dir);
                continue;
            }
            for entry in std::fs::read_dir(dir).into_iter().flatten().flatten() {
                let path = entry.path();
                let _ = if path.is_dir() {
                    std::fs::remove_dir_all(&path)
                } else {
                    std::fs::remove_file(&path)
                };
            }
        }
        return Err(DepotError::new(
            e.code,
            format!(
                "{}; nothing was switched and the target was cleared",
                e.message
            ),
        ));
    }
    drop(source);
    let synced = config_path
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .map_or(Ok(()), sync_dir);

    if moves_blobs && !old_blobs.starts_with(&old_state) {
        crate::backup::set_aside(&old_blobs)?;
    }
    crate::backup::set_aside(&old_state)?;
    synced.map_err(|e| {
        io(
            "the config is switched and the move is done, but its folder could not be synced",
            e,
        )
    })?;
    Ok(Moved { passengers, trips })
}

pub fn move_to(
    config: Option<&Path>,
    to: &Path,
    blobs: Option<&Path>,
) -> Result<serde_json::Value, DepotError> {
    let path = discover(config).ok_or_else(|| fail("no config file found, pass --config"))?;
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| d.as_millis() as u64);
    let moved = move_state(&path, to, blobs, now, &crate::audit::current_actor())?;
    Ok(serde_json::json!({"passengers": moved.passengers, "trips": moved.trips}))
}

pub fn run(config: Option<&Path>, to: &Path, blobs: Option<&Path>, json: bool) -> u8 {
    match move_to(config, to, blobs) {
        Ok(moved) if json => {
            println!("{moved}");
            0
        }
        Ok(moved) => {
            println!(
                "moved {} passengers and {} trips to {}; the old directory is kept as .superseded, start the coordinator again",
                moved["passengers"],
                moved["trips"],
                to.display()
            );
            0
        }
        Err(e) => {
            eprintln!("depot: {}", e.message);
            exit::VALIDATION
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use rusqlite::params;

    const FLEET: &str = "lab";

    fn seed(dir: &Path, running: bool) {
        for sub in ["luggage", "parcels/att-1", "staging", "logs"] {
            std::fs::create_dir_all(dir.join(sub)).unwrap();
        }
        let db = store::open(&dir.join("journal.sqlite"), FLEET).unwrap();
        for n in 1..=3 {
            let state = if running && n == 2 {
                "running"
            } else {
                "succeeded"
            };
            db.execute(
                "INSERT INTO passengers (id, principal, idempotency_key, request, trip_id, created_ms) VALUES (?1, 'ci', ?1, '{}', ?2, 1)",
                params![format!("passenger-{n}"), format!("att-{n}")],
            )
            .unwrap();
            db.execute(
                "INSERT INTO trips (id, ticket_id, number, state, created_ms, updated_ms) VALUES (?1, ?2, 1, ?3, 1, 1)",
                params![format!("att-{n}"), format!("passenger-{n}"), state],
            )
            .unwrap();
        }
        std::fs::write(dir.join("runner.key"), b"secret key").unwrap();
        std::fs::write(dir.join("tokens.json"), b"{\"tokens\":[]}").unwrap();
        std::fs::write(dir.join("luggage/abc.json"), b"{}").unwrap();
        std::fs::write(dir.join("logs/att-1.jsonl"), b"{\"seq\":1}\n").unwrap();
    }

    fn config_file(root: &Path, state: &Path, extra: &str) -> PathBuf {
        let path = root.join("config.toml");
        std::fs::write(&path, format!("[server]\nstate_dir = {:?}\n{extra}", state)).unwrap();
        path
    }

    fn counts(dir: &Path) -> (i64, i64) {
        let db = store::open(&dir.join("journal.sqlite"), FLEET).unwrap();
        let one = |sql: &str| db.query_row(sql, [], |r| r.get::<_, i64>(0)).unwrap();
        (
            one("SELECT COUNT(*) FROM passengers"),
            one("SELECT COUNT(*) FROM trips"),
        )
    }

    #[test]
    fn the_state_moves_with_its_files_the_config_follows_and_the_old_directory_is_kept_671() {
        let root = tempfile::tempdir().unwrap();
        let old = root.path().join("state");
        seed(&old, false);
        let config = config_file(root.path(), &old, "");
        let to = root.path().join("fast").join("state");
        let moved = move_state(&config, &to, None, 5_000, "rom").unwrap();
        assert_eq!((moved.passengers, moved.trips), (3, 3));
        assert_eq!(counts(&to), (3, 3));
        assert_eq!(std::fs::read(to.join("runner.key")).unwrap(), b"secret key");
        assert!(to.join("luggage/abc.json").is_file());
        assert!(to.join("logs/att-1.jsonl").is_file());
        assert!(!old.exists());
        assert!(root
            .path()
            .join("state.superseded/journal.sqlite")
            .is_file());
        let loaded = DepotConfig::load(Some(&config)).unwrap();
        assert_eq!(loaded.server.state_dir, to);
        assert_eq!(loaded.server.blob_dir(), to);
        let db = store::open(&to.join("journal.sqlite"), FLEET).unwrap();
        let entries = crate::audit::since(&db, 0).unwrap();
        let entry = entries
            .iter()
            .find(|e| e.kind == "state-move")
            .expect("an audit event");
        assert_eq!(entry.actor, "rom");
        assert_eq!(entry.at_ms, 5_000);
        assert_eq!(entry.detail["passengers"], 3);
    }

    #[test]
    fn blobs_go_to_their_own_directory_and_the_journal_stays_small_671() {
        let root = tempfile::tempdir().unwrap();
        let old = root.path().join("state");
        seed(&old, false);
        let config = config_file(root.path(), &old, "");
        let to = root.path().join("fast");
        let blobs = root.path().join("big");
        move_state(&config, &to, Some(&blobs), 5_000, "rom").unwrap();
        assert!(to.join("journal.sqlite").is_file());
        assert!(to.join("runner.key").is_file());
        for sub in ["luggage", "logs", "parcels", "staging"] {
            assert!(!to.join(sub).exists(), "{sub} stayed with the journal");
        }
        assert!(blobs.join("luggage/abc.json").is_file());
        assert!(blobs.join("logs/att-1.jsonl").is_file());
        let loaded = DepotConfig::load(Some(&config)).unwrap();
        assert_eq!(loaded.server.state_dir, to);
        assert_eq!(loaded.server.blob_dir(), blobs);
    }

    #[test]
    fn a_blob_dir_already_set_stays_where_it_is_when_only_the_journal_moves_671() {
        let root = tempfile::tempdir().unwrap();
        let old = root.path().join("state");
        let blobs = root.path().join("big");
        seed(&old, false);
        std::fs::create_dir_all(&blobs).unwrap();
        std::fs::rename(old.join("logs"), blobs.join("logs")).unwrap();
        let config = config_file(root.path(), &old, &format!("blob_dir = {blobs:?}\n"));
        let to = root.path().join("fast");
        move_state(&config, &to, None, 5_000, "rom").unwrap();
        assert!(blobs.join("logs/att-1.jsonl").is_file());
        assert!(!to.join("logs").exists());
        assert_eq!(
            DepotConfig::load(Some(&config)).unwrap().server.blob_dir(),
            blobs
        );
    }

    #[test]
    fn a_running_passenger_stops_the_move_and_nothing_changes_671() {
        let root = tempfile::tempdir().unwrap();
        let old = root.path().join("state");
        seed(&old, true);
        let config = config_file(root.path(), &old, "");
        let before = std::fs::read_to_string(&config).unwrap();
        let to = root.path().join("fast");
        let err = move_state(&config, &to, None, 5_000, "rom").unwrap_err();
        assert!(err.message.contains("running"), "{}", err.message);
        assert!(old.join("journal.sqlite").is_file());
        assert!(!to.exists());
        assert_eq!(std::fs::read_to_string(&config).unwrap(), before);
    }

    #[test]
    fn a_destination_that_already_holds_files_is_refused_671() {
        let root = tempfile::tempdir().unwrap();
        let old = root.path().join("state");
        seed(&old, false);
        let config = config_file(root.path(), &old, "");
        let to = root.path().join("fast");
        std::fs::create_dir_all(&to).unwrap();
        std::fs::write(to.join("something"), b"x").unwrap();
        let err = move_state(&config, &to, None, 5_000, "rom").unwrap_err();
        assert!(err.message.contains("not empty"), "{}", err.message);
        assert!(old.join("journal.sqlite").is_file());
    }

    #[test]
    fn a_running_coordinator_holds_the_lock_and_the_move_is_refused_671() {
        let root = tempfile::tempdir().unwrap();
        let old = root.path().join("state");
        seed(&old, false);
        let held = std::fs::OpenOptions::new()
            .create(true)
            .truncate(false)
            .write(true)
            .open(old.join("coordinator.lock"))
            .unwrap();
        held.try_lock().unwrap();
        let config = config_file(root.path(), &old, "");
        let before = std::fs::read_to_string(&config).unwrap();
        let to = root.path().join("fast");
        let err = move_state(&config, &to, None, 5_000, "rom").unwrap_err();
        assert!(
            err.message.contains("coordinator is running"),
            "{}",
            err.message
        );
        assert!(!to.exists());
        assert!(old.join("journal.sqlite").is_file());
        assert_eq!(std::fs::read_to_string(&config).unwrap(), before);
    }

    #[test]
    fn a_blob_dir_inside_the_state_dir_moves_with_it_and_never_points_at_the_old_one_671() {
        let root = tempfile::tempdir().unwrap();
        let old = root.path().join("state");
        seed(&old, false);
        std::fs::create_dir_all(old.join("blobs")).unwrap();
        std::fs::rename(old.join("logs"), old.join("blobs/logs")).unwrap();
        let config = config_file(
            root.path(),
            &old,
            &format!("blob_dir = {:?}\n", old.join("blobs")),
        );
        let to = root.path().join("fast");
        move_state(&config, &to, None, 5_000, "rom").unwrap();
        let blobs = DepotConfig::load(Some(&config))
            .unwrap()
            .server
            .blob_dir()
            .to_path_buf();
        assert!(blobs.starts_with(&to), "{}", blobs.display());
        assert!(blobs.join("logs/att-1.jsonl").is_file());
    }

    #[test]
    fn a_blob_dir_equal_to_the_state_dir_follows_the_state_dir_671() {
        let root = tempfile::tempdir().unwrap();
        let old = root.path().join("state");
        seed(&old, false);
        let config = config_file(root.path(), &old, &format!("blob_dir = {old:?}\n"));
        let to = root.path().join("fast");
        move_state(&config, &to, None, 5_000, "rom").unwrap();
        let loaded = DepotConfig::load(Some(&config)).unwrap();
        assert_eq!(loaded.server.blob_dir(), to);
        assert!(to.join("logs/att-1.jsonl").is_file());
    }

    #[test]
    fn a_failed_copy_leaves_nothing_behind_and_the_same_move_can_be_run_again_671() {
        let root = tempfile::tempdir().unwrap();
        let old = root.path().join("state");
        seed(&old, false);
        let config = config_file(root.path(), &old, "");
        let before = std::fs::read_to_string(&config).unwrap();
        let to = root.path().join("fast");
        let blocker = root.path().join("blocker");
        std::fs::write(&blocker, b"a file, not a directory").unwrap();
        assert!(move_state(&config, &to, Some(&blocker.join("blobs")), 5_000, "rom").is_err());
        assert!(!to.exists(), "the half-filled target is gone");
        assert!(old.join("journal.sqlite").is_file());
        assert_eq!(std::fs::read_to_string(&config).unwrap(), before);
        move_state(&config, &to, Some(&root.path().join("big")), 6_000, "rom").unwrap();
        assert!(to.join("journal.sqlite").is_file());
    }

    #[test]
    fn a_failed_folder_sync_after_the_config_switched_keeps_the_new_state_671() {
        let root = tempfile::tempdir().unwrap();
        let old = root.path().join("state");
        seed(&old, false);
        let config = config_file(root.path(), &old, "");
        let to = root.path().join("fast");
        let refuse = |_: &Path| Err(std::io::Error::other("sync refused"));
        let err = move_state_with(&config, &to, None, 5_000, "rom", &refuse).unwrap_err();
        assert!(err.message.contains("sync refused"), "{}", err.message);
        assert_eq!(
            DepotConfig::load(Some(&config)).unwrap().server.state_dir,
            to
        );
        assert_eq!(counts(&to), (3, 3));
        assert!(to.join("runner.key").is_file());
    }

    #[test]
    fn an_existing_superseded_directory_is_not_overwritten_671() {
        let root = tempfile::tempdir().unwrap();
        let old = root.path().join("state");
        seed(&old, false);
        std::fs::create_dir_all(root.path().join("state.superseded")).unwrap();
        let config = config_file(root.path(), &old, "");
        move_state(&config, &root.path().join("fast"), None, 5_000, "rom").unwrap();
        assert!(root
            .path()
            .join("state.superseded.1/journal.sqlite")
            .is_file());
    }
}
