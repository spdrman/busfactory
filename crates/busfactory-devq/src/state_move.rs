use std::path::{Path, PathBuf};

use busfactory_devq_core::config::DevqConfig;
use busfactory_devq_core::{DevqError, ErrorCode};

use crate::store;

#[derive(Debug)]
pub struct Moved {
    pub jobs: u64,
    pub attempts: u64,
}

pub fn run(config: Option<&Path>, _to: &Path, _blobs: Option<&Path>, _json: bool) -> u8 {
    let _ = config;
    busfactory_devq_core::outcome::exit::NOT_BUILT
}

pub fn move_state(
    _config: &Path,
    _to: &Path,
    _blobs: Option<&Path>,
    _now_ms: u64,
    _actor: &str,
) -> Result<Moved, DevqError> {
    Err(DevqError::new(ErrorCode::Internal, "state move is not built"))
}

#[cfg(test)]
mod tests {
    use super::*;
    use rusqlite::params;
    use std::path::Path;

    const POOL: &str = "lab";

    fn seed(dir: &Path, running: bool) {
        for sub in ["snapshots", "artifacts/att-1", "staging", "logs"] {
            std::fs::create_dir_all(dir.join(sub)).unwrap();
        }
        let db = store::open(&dir.join("journal.sqlite"), POOL).unwrap();
        for n in 1..=3 {
            let state = if running && n == 2 { "running" } else { "succeeded" };
            db.execute(
                "INSERT INTO jobs (id, principal, idempotency_key, request, attempt_id, created_ms) VALUES (?1, 'ci', ?1, '{}', ?2, 1)",
                params![format!("job-{n}"), format!("att-{n}")],
            )
            .unwrap();
            db.execute(
                "INSERT INTO attempts (id, job_id, number, state, created_ms, updated_ms) VALUES (?1, ?2, 1, ?3, 1, 1)",
                params![format!("att-{n}"), format!("job-{n}"), state],
            )
            .unwrap();
        }
        std::fs::write(dir.join("runner.key"), b"secret key").unwrap();
        std::fs::write(dir.join("tokens.json"), b"{\"tokens\":[]}").unwrap();
        std::fs::write(dir.join("snapshots/abc.json"), b"{}").unwrap();
        std::fs::write(dir.join("logs/att-1.jsonl"), b"{\"seq\":1}\n").unwrap();
    }

    fn config_file(root: &Path, state: &Path, extra: &str) -> PathBuf {
        let path = root.join("config.toml");
        std::fs::write(&path, format!("[server]\nstate_dir = {:?}\n{extra}", state)).unwrap();
        path
    }

    fn counts(dir: &Path) -> (i64, i64) {
        let db = store::open(&dir.join("journal.sqlite"), POOL).unwrap();
        let one = |sql: &str| db.query_row(sql, [], |r| r.get::<_, i64>(0)).unwrap();
        (one("SELECT COUNT(*) FROM jobs"), one("SELECT COUNT(*) FROM attempts"))
    }

    #[test]
    fn the_state_moves_with_its_files_the_config_follows_and_the_old_directory_is_kept_671() {
        let root = tempfile::tempdir().unwrap();
        let old = root.path().join("state");
        seed(&old, false);
        let config = config_file(root.path(), &old, "");
        let to = root.path().join("fast").join("state");
        let moved = move_state(&config, &to, None, 5_000, "rom").unwrap();
        assert_eq!((moved.jobs, moved.attempts), (3, 3));
        assert_eq!(counts(&to), (3, 3));
        assert_eq!(std::fs::read(to.join("runner.key")).unwrap(), b"secret key");
        assert!(to.join("snapshots/abc.json").is_file());
        assert!(to.join("logs/att-1.jsonl").is_file());
        assert!(!old.exists());
        assert!(root.path().join("state.superseded/journal.sqlite").is_file());
        let loaded = DevqConfig::load(Some(&config)).unwrap();
        assert_eq!(loaded.server.state_dir, to);
        assert_eq!(loaded.server.blob_dir(), to);
        let db = store::open(&to.join("journal.sqlite"), POOL).unwrap();
        let entries = crate::audit::since(&db, 0).unwrap();
        let entry = entries.iter().find(|e| e.kind == "state-move").expect("an audit event");
        assert_eq!(entry.actor, "rom");
        assert_eq!(entry.at_ms, 5_000);
        assert_eq!(entry.detail["jobs"], 3);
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
        for sub in ["snapshots", "logs", "artifacts", "staging"] {
            assert!(!to.join(sub).exists(), "{sub} stayed with the journal");
        }
        assert!(blobs.join("snapshots/abc.json").is_file());
        assert!(blobs.join("logs/att-1.jsonl").is_file());
        let loaded = DevqConfig::load(Some(&config)).unwrap();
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
        assert_eq!(DevqConfig::load(Some(&config)).unwrap().server.blob_dir(), blobs);
    }

    #[test]
    fn a_running_job_stops_the_move_and_nothing_changes_671() {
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
    fn an_existing_superseded_directory_is_not_overwritten_671() {
        let root = tempfile::tempdir().unwrap();
        let old = root.path().join("state");
        seed(&old, false);
        std::fs::create_dir_all(root.path().join("state.superseded")).unwrap();
        let config = config_file(root.path(), &old, "");
        move_state(&config, &root.path().join("fast"), None, 5_000, "rom").unwrap();
        assert!(root.path().join("state.superseded.1/journal.sqlite").is_file());
    }
}
