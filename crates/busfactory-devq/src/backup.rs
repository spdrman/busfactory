use std::collections::BTreeMap;
use std::path::Path;

use busfactory_devq_core::DevqError;
use serde::{Deserialize, Serialize};

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Manifest {
    pub created_ms: u64,
    pub pool: String,
    pub job_count: u64,
    pub files: BTreeMap<String, String>,
}

#[derive(Clone, Debug, PartialEq)]
pub struct DrillReport {
    pub job_count: u64,
    pub files_checked: usize,
}

pub fn dir_name(created_ms: u64) -> String {
    let _ = created_ms;
    todo!()
}

pub fn take(
    state_dir: &Path,
    target: &Path,
    pool: &str,
    now_ms: u64,
) -> Result<Manifest, DevqError> {
    let _ = (state_dir, target, pool, now_ms);
    todo!()
}

pub fn drill(backup: &Path, scratch: &Path) -> Result<DrillReport, DevqError> {
    let _ = (backup, scratch);
    todo!()
}

pub fn prune(parent: &Path, keep: usize) -> Result<Vec<String>, DevqError> {
    let _ = (parent, keep);
    todo!()
}

pub fn overdue(
    now_ms: u64,
    last_backup_ms: Option<u64>,
    every_s: u64,
    last_passing_drill_ms: Option<u64>,
) -> Vec<String> {
    let _ = (now_ms, last_backup_ms, every_s, last_passing_drill_ms);
    todo!()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::store;
    use rusqlite::params;
    use sha2::{Digest, Sha256};

    const POOL: &str = "lab";

    fn sha(bytes: &[u8]) -> String {
        Sha256::digest(bytes)
            .iter()
            .map(|b| format!("{b:02x}"))
            .collect()
    }

    fn state(dir: &Path) -> rusqlite::Connection {
        for sub in ["snapshots", "artifacts/att-1"] {
            std::fs::create_dir_all(dir.join(sub)).unwrap();
        }
        let db = store::open(&dir.join("journal.sqlite"), POOL).unwrap();
        for n in 1..=3 {
            db.execute(
                "INSERT INTO jobs (id, principal, idempotency_key, request, attempt_id, created_ms) VALUES (?1, 'ci', ?1, '{}', ?2, 1)",
                params![format!("job-{n}"), format!("att-{n}")],
            )
            .unwrap();
            db.execute(
                "INSERT INTO attempts (id, job_id, number, state, created_ms, updated_ms) VALUES (?1, ?2, 1, 'queued', 1, 1)",
                params![format!("att-{n}"), format!("job-{n}")],
            )
            .unwrap();
        }
        let artifact = b"artifact bytes";
        let artifact_sha = sha(artifact);
        std::fs::write(dir.join("artifacts/att-1").join(&artifact_sha), artifact).unwrap();
        db.execute(
            "INSERT INTO artifacts (attempt_id, id, name, size, sha256) VALUES ('att-1', 'a1', 'out.txt', 14, ?1)",
            [&artifact_sha],
        )
        .unwrap();
        std::fs::write(dir.join("snapshots/abc.json"), b"{}").unwrap();
        std::fs::write(dir.join("snapshots/abc.tar.zst"), b"snapshot").unwrap();
        db.execute(
            "INSERT INTO snapshots (digest, bytes, created_ms) VALUES ('abc', 8, 1)",
            [],
        )
        .unwrap();
        std::fs::write(dir.join("runner.key"), b"secret key").unwrap();
        std::fs::write(dir.join("tokens.json"), b"{\"tokens\":[]}").unwrap();
        db
    }

    #[test]
    fn a_backup_is_taken_while_the_journal_is_open_and_lists_everything_it_holds() {
        let root = tempfile::tempdir().unwrap();
        let live = root.path().join("state");
        let db = state(&live);
        let target = root.path().join("copies").join(dir_name(5_000));
        let manifest = take(&live, &target, POOL, 5_000).unwrap();
        drop(db);
        assert_eq!(manifest.job_count, 3);
        assert_eq!(manifest.pool, POOL);
        assert_eq!(manifest.created_ms, 5_000);
        let names: Vec<&str> = manifest.files.keys().map(String::as_str).collect();
        assert!(names.contains(&"journal.sqlite"));
        assert!(names.contains(&"runner.key"));
        assert!(names.contains(&"tokens.json"));
        assert!(names.contains(&"snapshots/abc.json"));
        assert!(names.contains(&"snapshots/abc.tar.zst"));
        assert!(names.iter().any(|n| n.starts_with("artifacts/att-1/")));
        assert_eq!(manifest.files["runner.key"], sha(b"secret key"));
        let on_disk: Manifest =
            serde_json::from_slice(&std::fs::read(target.join("manifest.json")).unwrap()).unwrap();
        assert_eq!(on_disk, manifest);
    }

    #[test]
    fn the_drill_restores_a_backup_in_a_scratch_directory_and_counts_the_jobs() {
        let root = tempfile::tempdir().unwrap();
        let live = root.path().join("state");
        let _db = state(&live);
        let target = root.path().join("copies").join(dir_name(7_000));
        let manifest = take(&live, &target, POOL, 7_000).unwrap();
        let scratch = root.path().join("scratch");
        let report = drill(&target, &scratch).unwrap();
        assert_eq!(report.job_count, 3);
        assert_eq!(report.files_checked, manifest.files.len());
        assert!(live.join("journal.sqlite").exists());
    }

    #[test]
    fn a_flipped_byte_in_a_backed_up_file_fails_the_drill() {
        let root = tempfile::tempdir().unwrap();
        let live = root.path().join("state");
        let _db = state(&live);
        let target = root.path().join("copies").join(dir_name(9_000));
        take(&live, &target, POOL, 9_000).unwrap();
        std::fs::write(target.join("runner.key"), b"secret kez").unwrap();
        let err = drill(&target, &root.path().join("scratch")).unwrap_err();
        assert!(err.message.contains("runner.key"), "{}", err.message);
    }

    #[test]
    fn a_missing_file_and_a_damaged_journal_both_fail_the_drill() {
        let root = tempfile::tempdir().unwrap();
        let live = root.path().join("state");
        let _db = state(&live);
        let target = root.path().join("copies").join(dir_name(11_000));
        take(&live, &target, POOL, 11_000).unwrap();
        std::fs::remove_file(target.join("tokens.json")).unwrap();
        let err = drill(&target, &root.path().join("scratch-a")).unwrap_err();
        assert!(err.message.contains("tokens.json"), "{}", err.message);

        let other = root.path().join("copies").join(dir_name(12_000));
        take(&live, &other, POOL, 12_000).unwrap();
        let journal = other.join("journal.sqlite");
        let mut bytes = std::fs::read(&journal).unwrap();
        bytes.truncate(bytes.len() / 2);
        std::fs::write(&journal, bytes).unwrap();
        assert!(drill(&other, &root.path().join("scratch-b")).is_err());
    }

    #[test]
    fn the_drill_refuses_a_job_count_that_does_not_match_the_manifest() {
        let root = tempfile::tempdir().unwrap();
        let live = root.path().join("state");
        let _db = state(&live);
        let target = root.path().join("copies").join(dir_name(13_000));
        let mut manifest = take(&live, &target, POOL, 13_000).unwrap();
        manifest.job_count = 99;
        std::fs::write(
            target.join("manifest.json"),
            serde_json::to_vec(&manifest).unwrap(),
        )
        .unwrap();
        let err = drill(&target, &root.path().join("scratch")).unwrap_err();
        assert!(
            err.message.contains("99") && err.message.contains('3'),
            "{}",
            err.message
        );
    }

    #[test]
    fn the_newest_backups_are_kept() {
        let root = tempfile::tempdir().unwrap();
        for ms in [1u64, 2, 3, 4] {
            std::fs::create_dir_all(root.path().join(dir_name(ms))).unwrap();
        }
        std::fs::create_dir_all(root.path().join("not-a-backup")).unwrap();
        let removed = prune(root.path(), 2).unwrap();
        assert_eq!(removed, [dir_name(1), dir_name(2)]);
        assert!(root.path().join(dir_name(3)).exists());
        assert!(root.path().join(dir_name(4)).exists());
        assert!(root.path().join("not-a-backup").exists());
    }

    #[test]
    fn directory_names_sort_by_time() {
        assert!(dir_name(9) < dir_name(10));
        assert!(dir_name(99_999) < dir_name(1_000_000));
    }

    #[test]
    fn doctor_fails_a_stale_backup_and_a_missing_drill() {
        let day = 86_400_000u64;
        let now = 30 * day;
        let every = 900;
        assert!(overdue(now, Some(now - 1_000_000), every, Some(now - day)).is_empty());
        let stale = overdue(now, Some(now - 2_000_000), every, Some(now - day));
        assert_eq!(stale.len(), 1);
        assert!(stale[0].contains("backup"));
        let never = overdue(now, None, every, None);
        assert_eq!(never.len(), 2);
        let old_drill = overdue(now, Some(now - 1000), every, Some(now - 8 * day));
        assert_eq!(old_drill.len(), 1);
        assert!(old_drill[0].contains("drill"));
    }
}
