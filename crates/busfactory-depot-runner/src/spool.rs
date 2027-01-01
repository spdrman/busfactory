use std::io::Write;
use std::os::unix::fs::{DirBuilderExt, OpenOptionsExt};
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime};

use busfactory_depot_core::report::FinalReport;
use serde::{Deserialize, Serialize};

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Spooled {
    pub base: String,
    pub token: String,
    pub ca_pem: Option<String>,
    pub report: FinalReport,
}

pub fn write(dir: &Path, spooled: &Spooled) -> std::io::Result<PathBuf> {
    std::fs::DirBuilder::new()
        .recursive(true)
        .mode(0o700)
        .create(dir)?;
    let name = format!("{}.json", spooled.report.trip_id);
    let temporary = dir.join(format!("{name}.tmp"));
    let mut file = std::fs::OpenOptions::new()
        .write(true)
        .create(true)
        .truncate(true)
        .mode(0o600)
        .open(&temporary)?;
    file.write_all(&serde_json::to_vec(spooled).map_err(std::io::Error::other)?)?;
    file.sync_all()?;
    let path = dir.join(name);
    std::fs::rename(&temporary, &path)?;
    Ok(path)
}

pub fn pending(dir: &Path) -> Vec<PathBuf> {
    let entries: Vec<PathBuf> = std::fs::read_dir(dir)
        .into_iter()
        .flatten()
        .flatten()
        .map(|entry| entry.path())
        .collect();
    let mut found: Vec<PathBuf> = entries
        .iter()
        .filter(|path| path.is_dir())
        .flat_map(|passenger| std::fs::read_dir(passenger).into_iter().flatten().flatten())
        .map(|entry| entry.path())
        .chain(entries.iter().filter(|path| path.is_file()).cloned())
        .filter(|path| path.extension().is_some_and(|e| e == "json"))
        .collect();
    found.sort();
    found
}

pub fn read(path: &Path) -> Result<Spooled, String> {
    let bytes = std::fs::read(path).map_err(|e| format!("{}: {e}", path.display()))?;
    serde_json::from_slice(&bytes).map_err(|e| format!("{}: {e}", path.display()))
}

pub fn expire(dir: &Path, now: SystemTime, keep: Duration) -> Vec<PathBuf> {
    let mut removed = Vec::new();
    for path in pending(dir) {
        let age = std::fs::metadata(&path)
            .and_then(|m| m.modified())
            .ok()
            .and_then(|modified| now.duration_since(modified).ok());
        if age.is_some_and(|age| age > keep) && std::fs::remove_file(&path).is_ok() {
            removed.push(path);
        }
    }
    removed
}

#[cfg(test)]
mod tests {
    use super::*;
    use busfactory_depot_core::report::Termination;
    use busfactory_depot_core::{TicketId, TripId};
    use std::os::unix::fs::PermissionsExt;

    fn spooled() -> Spooled {
        Spooled {
            base: "https://coordinator:8787/runner/v1/abc".into(),
            token: "secret-token".into(),
            ca_pem: Some("PEM".into()),
            report: FinalReport {
                ticket_id: TicketId::new(),
                trip_id: TripId::new(),
                termination: Termination::Exited,
                command_exit_code: Some(0),
                signal: None,
                started_at_ms: 1,
                finished_at_ms: 2,
                last_log_seq: 3,
                logs_truncated: false,
                parcels: Vec::new(),
                parcel_counts: Vec::new(),
                missing_parcels: Vec::new(),
                oom_killed: false,
                peak_memory_bytes: None,
                peak_anon_bytes: None,
                cpu_usec: None,
                memory_stall_percent: None,
                refault_bytes: None,
                cache: None,
                keep: None,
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
        assert_eq!(
            path.file_name().unwrap().to_str().unwrap(),
            format!("{}.json", s.report.trip_id)
        );
        assert_eq!(
            std::fs::metadata(&path).unwrap().permissions().mode() & 0o777,
            0o600
        );
        assert_eq!(
            std::fs::metadata(&spool).unwrap().permissions().mode() & 0o777,
            0o700
        );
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
    fn reports_in_a_per_passenger_subdirectory_are_found_and_expired() {
        let dir = tempfile::tempdir().unwrap();
        let passenger = dir.path().join("trip-1");
        let path = write(&passenger, &spooled()).unwrap();
        assert_eq!(pending(dir.path()), std::slice::from_ref(&path));
        let later = SystemTime::now() + Duration::from_secs(7200);
        assert_eq!(expire(dir.path(), later, Duration::from_secs(3600)), [path]);
    }

    #[test]
    fn old_spools_are_dropped_and_new_ones_kept() {
        let dir = tempfile::tempdir().unwrap();
        let path = write(dir.path(), &spooled()).unwrap();
        let soon = SystemTime::now() + Duration::from_secs(60);
        assert!(expire(dir.path(), soon, Duration::from_secs(3600)).is_empty());
        assert!(path.exists());
        let later = SystemTime::now() + Duration::from_secs(7200);
        assert_eq!(
            expire(dir.path(), later, Duration::from_secs(3600)),
            std::slice::from_ref(&path)
        );
        assert!(!path.exists());
    }
}
