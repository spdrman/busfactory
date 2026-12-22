use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime};

use busfactory_devq_core::report::FinalReport;
use serde::{Deserialize, Serialize};

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Spooled {
    pub base: String,
    pub token: String,
    pub ca_pem: Option<String>,
    pub report: FinalReport,
}

pub fn write(dir: &Path, spooled: &Spooled) -> std::io::Result<PathBuf> {
    let _ = (dir, spooled);
    todo!()
}

pub fn pending(dir: &Path) -> Vec<PathBuf> {
    let _ = dir;
    todo!()
}

pub fn read(path: &Path) -> Result<Spooled, String> {
    let _ = path;
    todo!()
}

pub fn expire(dir: &Path, now: SystemTime, keep: Duration) -> Vec<PathBuf> {
    let _ = (dir, now, keep);
    todo!()
}

#[cfg(test)]
mod tests {
    use super::*;
    use busfactory_devq_core::report::Termination;
    use busfactory_devq_core::{AttemptId, JobId};
    use std::os::unix::fs::PermissionsExt;

    fn spooled() -> Spooled {
        Spooled {
            base: "https://coordinator:8787/runner/v1/abc".into(),
            token: "secret-token".into(),
            ca_pem: Some("PEM".into()),
            report: FinalReport {
                job_id: JobId::new(),
                attempt_id: AttemptId::new(),
                termination: Termination::Exited,
                command_exit_code: Some(0),
                signal: None,
                started_at_ms: 1,
                finished_at_ms: 2,
                last_log_seq: 3,
                logs_truncated: false,
                artifacts: Vec::new(),
                missing_artifacts: Vec::new(),
                oom_killed: false,
                message: None,
                collection_error: None,
            },
        }
    }

    #[test]
    fn a_spooled_report_survives_the_round_trip_and_stays_private() {
        let dir = tempfile::tempdir().unwrap();
        let spool = dir.path().join("spool");
        let s = spooled();
        let path = write(&spool, &s).unwrap();
        assert_eq!(path.file_name().unwrap().to_str().unwrap(), format!("{}.json", s.report.attempt_id));
        assert_eq!(std::fs::metadata(&path).unwrap().permissions().mode() & 0o777, 0o600);
        assert_eq!(std::fs::metadata(&spool).unwrap().permissions().mode() & 0o777, 0o700);
        assert_eq!(read(&path).unwrap(), s);
        assert_eq!(pending(&spool), [path]);
    }

    #[test]
    fn half_written_and_foreign_files_are_not_pending() {
        let dir = tempfile::tempdir().unwrap();
        write(dir.path(), &spooled()).unwrap();
        std::fs::write(dir.path().join("x.json.tmp"), b"{").unwrap();
        std::fs::write(dir.path().join("notes.txt"), b"hi").unwrap();
        assert_eq!(pending(dir.path()).len(), 1);
        assert!(pending(&dir.path().join("missing")).is_empty());
        assert!(read(&dir.path().join("notes.txt")).is_err());
    }

    #[test]
    fn old_spools_are_dropped_and_new_ones_kept() {
        let dir = tempfile::tempdir().unwrap();
        let path = write(dir.path(), &spooled()).unwrap();
        let soon = SystemTime::now() + Duration::from_secs(60);
        assert!(expire(dir.path(), soon, Duration::from_secs(3600)).is_empty());
        assert!(path.exists());
        let later = SystemTime::now() + Duration::from_secs(7200);
        assert_eq!(expire(dir.path(), later, Duration::from_secs(3600)), [path.clone()]);
        assert!(!path.exists());
    }
}
