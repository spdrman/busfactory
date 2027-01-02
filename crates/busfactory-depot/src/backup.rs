use std::collections::BTreeMap;
use std::path::Path;

use busfactory_depot_core::config::{parse_duration_seconds, Backup};
use busfactory_depot_core::{DepotError, ErrorCode};
use rusqlite::Connection;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

use crate::store;

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Manifest {
    pub created_ms: u64,
    pub fleet: String,
    pub passenger_count: u64,
    pub files: BTreeMap<String, String>,
}

#[derive(Clone, Debug, PartialEq)]
pub struct DrillReport {
    pub passenger_count: u64,
    pub files_checked: usize,
}

const MANIFEST: &str = "manifest.json";
const BACKUP_PREFIX: &str = "backup-";
const DRILL_WINDOW_MS: u64 = 7 * 86_400_000;

fn io(what: &str, e: impl std::fmt::Display) -> DepotError {
    DepotError::new(ErrorCode::Internal, format!("{what}: {e}"))
}

fn sha256_file(path: &Path) -> Result<String, DepotError> {
    let mut file = std::fs::File::open(path).map_err(|e| io(&path.display().to_string(), e))?;
    let mut hasher = Sha256::new();
    std::io::copy(&mut file, &mut hasher).map_err(|e| io(&path.display().to_string(), e))?;
    Ok(hasher
        .finalize()
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect())
}

fn copy_in(
    state_dir: &Path,
    target: &Path,
    relative: &str,
    files: &mut BTreeMap<String, String>,
) -> Result<(), DepotError> {
    let from = state_dir.join(relative);
    if !from.is_file() {
        return Ok(());
    }
    let to = target.join(relative);
    if let Some(parent) = to.parent() {
        std::fs::create_dir_all(parent).map_err(|e| io("backup directory", e))?;
    }
    std::fs::copy(&from, &to).map_err(|e| io(relative, e))?;
    files.insert(relative.to_string(), sha256_file(&to)?);
    Ok(())
}

pub fn dir_name(created_ms: u64) -> String {
    format!("{BACKUP_PREFIX}{created_ms:020}")
}

pub fn take(
    state_dir: &Path,
    blob_dir: &Path,
    target: &Path,
    fleet: &str,
    now_ms: u64,
) -> Result<Manifest, DepotError> {
    std::fs::create_dir_all(target).map_err(|e| io("backup directory", e))?;
    let journal = target.join("journal.sqlite");
    let source = Connection::open_with_flags(
        state_dir.join("journal.sqlite"),
        rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY,
    )
    .map_err(|e| io("journal", e))?;
    source
        .busy_timeout(std::time::Duration::from_secs(30))
        .map_err(|e| io("journal", e))?;
    source
        .execute("VACUUM INTO ?1", [journal.to_string_lossy().as_ref()])
        .map_err(|e| io("journal copy", e))?;
    let passenger_count: i64 = source
        .query_row("SELECT COUNT(*) FROM passengers", [], |r| r.get(0))
        .map_err(|e| io("journal", e))?;

    let mut files = BTreeMap::new();
    files.insert("journal.sqlite".to_string(), sha256_file(&journal)?);
    copy_in(state_dir, target, "runner.key", &mut files)?;
    copy_in(state_dir, target, "tokens.json", &mut files)?;
    let mut digests = source
        .prepare("SELECT digest FROM luggage")
        .map_err(|e| io("journal", e))?;
    for digest in digests
        .query_map([], |r| r.get::<_, String>(0))
        .map_err(|e| io("journal", e))?
    {
        let digest = digest.map_err(|e| io("journal", e))?;
        copy_in(
            blob_dir,
            target,
            &format!("luggage/{digest}.json"),
            &mut files,
        )?;
        copy_in(
            blob_dir,
            target,
            &format!("luggage/{digest}.tar.zst"),
            &mut files,
        )?;
    }
    let mut objects = source
        .prepare("SELECT sha256 FROM luggage_objects")
        .map_err(|e| io("journal", e))?;
    for sha256 in objects
        .query_map([], |r| r.get::<_, String>(0))
        .map_err(|e| io("journal", e))?
    {
        let sha256 = sha256.map_err(|e| io("journal", e))?;
        copy_in(
            blob_dir,
            target,
            &format!("luggage/objects/{}/{sha256}.zst", &sha256[..2]),
            &mut files,
        )?;
    }
    let mut trips = source
        .prepare("SELECT id FROM trips")
        .map_err(|e| io("journal", e))?;
    for trip in trips
        .query_map([], |r| r.get::<_, String>(0))
        .map_err(|e| io("journal", e))?
    {
        let trip = trip.map_err(|e| io("journal", e))?;
        copy_in(blob_dir, target, &format!("logs/{trip}.jsonl"), &mut files)?;
    }
    let mut parcels = source
        .prepare("SELECT trip_id, sha256 FROM parcels")
        .map_err(|e| io("journal", e))?;
    for row in parcels
        .query_map([], |r| Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?)))
        .map_err(|e| io("journal", e))?
    {
        let (trip, digest) = row.map_err(|e| io("journal", e))?;
        copy_in(
            blob_dir,
            target,
            &format!("parcels/{trip}/{digest}"),
            &mut files,
        )?;
    }

    let manifest = Manifest {
        created_ms: now_ms,
        fleet: fleet.to_string(),
        passenger_count: passenger_count as u64,
        files,
    };
    let json = serde_json::to_vec_pretty(&manifest).map_err(|e| io("manifest", e))?;
    std::fs::write(target.join(MANIFEST), json).map_err(|e| io("manifest", e))?;
    Ok(manifest)
}

pub fn drill(backup: &Path, scratch: &Path) -> Result<DrillReport, DepotError> {
    let raw = std::fs::read(backup.join(MANIFEST)).map_err(|e| io("manifest", e))?;
    let manifest: Manifest = serde_json::from_slice(&raw).map_err(|e| io("manifest", e))?;
    for (name, digest) in &manifest.files {
        let found = sha256_file(&backup.join(name))
            .map_err(|e| DepotError::new(ErrorCode::Internal, format!("{name}: {}", e.message)))?;
        if &found != digest {
            return Err(DepotError::new(
                ErrorCode::Internal,
                format!("{name} does not match its digest in the manifest"),
            ));
        }
    }
    std::fs::create_dir_all(scratch).map_err(|e| io("scratch directory", e))?;
    let restored = scratch.join("journal.sqlite");
    std::fs::copy(backup.join("journal.sqlite"), &restored).map_err(|e| io("journal", e))?;
    let db = store::open(&restored, &manifest.fleet)?;
    let verdict: String = db
        .query_row("PRAGMA integrity_check", [], |r| r.get(0))
        .map_err(|e| io("integrity check", e))?;
    if verdict != "ok" {
        return Err(DepotError::new(
            ErrorCode::Internal,
            format!("integrity check: {verdict}"),
        ));
    }
    let passengers: i64 = db
        .query_row("SELECT COUNT(*) FROM passengers", [], |r| r.get(0))
        .map_err(|e| io("journal", e))?;
    if passengers as u64 != manifest.passenger_count {
        return Err(DepotError::new(
            ErrorCode::Internal,
            format!(
                "the manifest says {} passengers, the restored journal has {passengers}",
                manifest.passenger_count
            ),
        ));
    }
    Ok(DrillReport {
        passenger_count: passengers as u64,
        files_checked: manifest.files.len(),
    })
}

pub fn prune(parent: &Path, keep: usize) -> Result<Vec<String>, DepotError> {
    let mut names: Vec<String> = std::fs::read_dir(parent)
        .map_err(|e| io("backup directory", e))?
        .flatten()
        .filter(|entry| entry.path().is_dir())
        .filter_map(|entry| entry.file_name().into_string().ok())
        .filter(|name| name.starts_with(BACKUP_PREFIX))
        .collect();
    names.sort();
    let drop_count = names.len().saturating_sub(keep);
    let removed: Vec<String> = names.into_iter().take(drop_count).collect();
    for name in &removed {
        std::fs::remove_dir_all(parent.join(name)).map_err(|e| io(name, e))?;
    }
    Ok(removed)
}

pub fn overdue(
    now_ms: u64,
    last_backup_ms: Option<u64>,
    every_s: u64,
    last_passing_drill_ms: Option<u64>,
) -> Vec<String> {
    let mut late = Vec::new();
    match last_backup_ms {
        None => late.push("no backup has been taken".to_string()),
        Some(at) if now_ms.saturating_sub(at) > every_s.saturating_mul(2000) => late.push(format!(
            "the last backup is {} s old, over two intervals of {every_s} s",
            now_ms.saturating_sub(at) / 1000
        )),
        Some(_) => {}
    }
    match last_passing_drill_ms {
        None => late.push("no restore drill has passed".to_string()),
        Some(at) if now_ms.saturating_sub(at) > DRILL_WINDOW_MS => {
            late.push("no restore drill has passed in the last 7 days".to_string())
        }
        Some(_) => {}
    }
    late
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Status {
    pub last_backup_ms: Option<u64>,
    pub last_drill_ms: Option<u64>,
    pub last_drill_ok: Option<bool>,
    pub last_passing_drill_ms: Option<u64>,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Step {
    pub what: String,
    pub argv: Vec<String>,
    pub write: Option<(String, String)>,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Failover {
    pub target_host: String,
    pub old_host: Option<String>,
    pub unit: String,
    pub state_dir: String,
    pub restore_dir: String,
    pub new_url: String,
    pub pointer_file: Option<String>,
}

fn verified(backup: &Path) -> Result<Manifest, DepotError> {
    let raw = std::fs::read(backup.join(MANIFEST)).map_err(|e| io("manifest", e))?;
    let manifest: Manifest = serde_json::from_slice(&raw).map_err(|e| io("manifest", e))?;
    for (name, digest) in &manifest.files {
        let found = sha256_file(&backup.join(name))
            .map_err(|e| DepotError::new(ErrorCode::Internal, format!("{name}: {}", e.message)))?;
        if &found != digest {
            return Err(DepotError::new(
                ErrorCode::Internal,
                format!("{name} does not match its digest in the manifest"),
            ));
        }
    }
    Ok(manifest)
}

const DRILL_FILE: &str = "drill.json";
const DRILL_EVERY_MS: u64 = 86_400_000;

#[derive(Serialize, Deserialize)]
struct DrillRecord {
    at_ms: u64,
    ok: bool,
    detail: String,
    last_passing_ms: Option<u64>,
}

pub(crate) fn set_aside(path: &Path) -> Result<(), DepotError> {
    let name = path
        .file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_default();
    let mut moved = path.with_file_name(format!("{name}.superseded"));
    let mut n = 1;
    while moved.exists() {
        moved = path.with_file_name(format!("{name}.superseded.{n}"));
        n += 1;
    }
    std::fs::rename(path, &moved).map_err(|e| io(&path.display().to_string(), e))
}

pub fn restore(backup: &Path, state_dir: &Path) -> Result<DrillReport, DepotError> {
    let manifest = verified(backup)?;
    std::fs::create_dir_all(state_dir).map_err(|e| io("state directory", e))?;
    let sidecars = ["journal.sqlite-wal", "journal.sqlite-shm"];
    for name in manifest.files.keys().map(String::as_str).chain(sidecars) {
        let existing = state_dir.join(name);
        if existing.is_file() {
            set_aside(&existing)?;
        }
    }
    for name in manifest.files.keys() {
        let to = state_dir.join(name);
        if let Some(parent) = to.parent() {
            std::fs::create_dir_all(parent).map_err(|e| io("state directory", e))?;
        }
        std::fs::copy(backup.join(name), &to).map_err(|e| io(name, e))?;
    }
    let db = store::open(&state_dir.join("journal.sqlite"), &manifest.fleet)?;
    let passengers: i64 = db
        .query_row("SELECT COUNT(*) FROM passengers", [], |r| r.get(0))
        .map_err(|e| io("journal", e))?;
    Ok(DrillReport {
        passenger_count: passengers as u64,
        files_checked: manifest.files.len(),
    })
}

fn newest(to: &Path) -> Option<(u64, std::path::PathBuf)> {
    std::fs::read_dir(to)
        .ok()?
        .flatten()
        .filter(|entry| entry.path().is_dir())
        .filter_map(|entry| {
            let name = entry.file_name().into_string().ok()?;
            let at = name.strip_prefix(BACKUP_PREFIX)?.parse::<u64>().ok()?;
            Some((at, entry.path()))
        })
        .max_by_key(|(at, _)| *at)
}

pub fn latest(to: &Path) -> Option<std::path::PathBuf> {
    newest(to).map(|(_, path)| path)
}

fn drill_record(to: &Path) -> Option<DrillRecord> {
    serde_json::from_slice(&std::fs::read(to.join(DRILL_FILE)).ok()?).ok()
}

pub fn status(to: &Path) -> Status {
    let record = drill_record(to);
    Status {
        last_backup_ms: newest(to).map(|(at, _)| at),
        last_drill_ms: record.as_ref().map(|r| r.at_ms),
        last_drill_ok: record.as_ref().map(|r| r.ok),
        last_passing_drill_ms: record.and_then(|r| r.last_passing_ms),
    }
}

pub fn record_drill(
    to: &Path,
    at_ms: u64,
    result: &Result<DrillReport, DepotError>,
) -> Result<(), DepotError> {
    let before = drill_record(to).and_then(|r| r.last_passing_ms);
    let record = DrillRecord {
        at_ms,
        ok: result.is_ok(),
        detail: match result {
            Ok(report) => format!(
                "{} passengers, {} files",
                report.passenger_count, report.files_checked
            ),
            Err(e) => e.message.clone(),
        },
        last_passing_ms: if result.is_ok() { Some(at_ms) } else { before },
    };
    std::fs::create_dir_all(to).map_err(|e| io("backup directory", e))?;
    let json = serde_json::to_vec_pretty(&record).map_err(|e| io("drill record", e))?;
    std::fs::write(to.join(DRILL_FILE), json).map_err(|e| io("drill record", e))
}

pub fn drill_container_args(image: &str, backup: &Path) -> Vec<String> {
    [
        "run",
        "--rm",
        "--network",
        "none",
        "--read-only",
        "--tmpfs",
        "/scratch",
        "--cpus",
        "1",
        "--memory",
        "512m",
        "--pids-limit",
        "128",
        "-v",
    ]
    .iter()
    .map(|a| a.to_string())
    .chain([
        format!("{}:/backup:ro", backup.display()),
        image.to_string(),
        "busfactory".to_string(),
        "depot".to_string(),
        "backup-drill".to_string(),
        "/backup".to_string(),
        "--scratch".to_string(),
        "/scratch".to_string(),
    ])
    .collect()
}

#[derive(Clone, Debug, PartialEq)]
pub struct CycleReport {
    pub backup: String,
    pub pruned: Vec<String>,
    pub drilled: Option<bool>,
}

pub fn cycle(
    state_dir: &Path,
    blob_dir: &Path,
    settings: &Backup,
    fleet: &str,
    now_ms: u64,
    docker: &dyn Fn(&[String]) -> Result<String, String>,
) -> Result<CycleReport, DepotError> {
    std::fs::create_dir_all(&settings.to).map_err(|e| io("backup directory", e))?;
    let name = dir_name(now_ms);
    let backup = settings.to.join(&name);
    take(state_dir, blob_dir, &backup, fleet, now_ms)?;
    let pruned = prune(&settings.to, settings.keep)?;
    let due = status(&settings.to)
        .last_drill_ms
        .is_none_or(|at| now_ms.saturating_sub(at) >= DRILL_EVERY_MS);
    let drilled = if due {
        let result = match &settings.drill_image {
            Some(image) => docker(&drill_container_args(image, &backup))
                .map_err(|e| DepotError::new(ErrorCode::Internal, e))
                .and_then(|_| {
                    let raw =
                        std::fs::read(backup.join(MANIFEST)).map_err(|e| io("manifest", e))?;
                    let manifest: Manifest =
                        serde_json::from_slice(&raw).map_err(|e| io("manifest", e))?;
                    Ok(DrillReport {
                        passenger_count: manifest.passenger_count,
                        files_checked: manifest.files.len(),
                    })
                }),
            None => {
                let scratch = tempfile::tempdir().map_err(|e| io("scratch directory", e))?;
                drill(&backup, scratch.path())
            }
        };
        record_drill(&settings.to, now_ms, &result)?;
        Some(result.is_ok())
    } else {
        None
    };
    Ok(CycleReport {
        backup: name,
        pruned,
        drilled,
    })
}

pub fn health(settings: &Backup, now_ms: u64) -> Vec<String> {
    let st = status(&settings.to);
    let every = parse_duration_seconds(&settings.every).unwrap_or(900);
    overdue(now_ms, st.last_backup_ms, every, st.last_passing_drill_ms)
}

pub fn sh_quote(word: &str) -> String {
    format!("'{}'", word.replace('\'', "'\\''"))
}

pub fn failover_plan(plan: &Failover, backup: &Path) -> Vec<Step> {
    let step = |what: &str, argv: Vec<String>| Step {
        what: what.to_string(),
        argv,
        write: None,
    };
    let words = |list: &[&str]| list.iter().map(|w| w.to_string()).collect::<Vec<String>>();
    let remote = |host: &str, command: &[&str]| {
        vec![
            "ssh".to_string(),
            "--".to_string(),
            host.to_string(),
            command
                .iter()
                .map(|w| sh_quote(w))
                .collect::<Vec<_>>()
                .join(" "),
        ]
    };
    let dir = backup.display().to_string();
    let mut steps = vec![step(
        "verify the latest backup restores",
        words(&["busfactory", "depot", "backup-drill", &dir]),
    )];
    if let Some(old) = &plan.old_host {
        steps.push(step(
            "stop the old coordinator",
            remote(old, &["sudo", "systemctl", "stop", &plan.unit]),
        ));
    }
    steps.push(step(
        "copy the backup to the target",
        words(&[
            "rsync",
            "-a",
            "-s",
            "--",
            &format!("{dir}/"),
            &format!("{}:{}/", plan.target_host, plan.restore_dir),
        ]),
    ));
    steps.push(step(
        "restore it into the state directory",
        remote(
            &plan.target_host,
            &[
                "busfactory",
                "depot",
                "backup-restore",
                &plan.restore_dir,
                &plan.state_dir,
            ],
        ),
    ));
    steps.push(step(
        "start the coordinator on the target",
        remote(
            &plan.target_host,
            &["sudo", "systemctl", "start", &plan.unit],
        ),
    ));
    if let Some(file) = &plan.pointer_file {
        steps.push(Step {
            what: "publish the new coordinator address".to_string(),
            argv: Vec::new(),
            write: Some((file.clone(), format!("{}\n", plan.new_url))),
        });
    }
    steps
}

pub fn run_steps(
    steps: &[Step],
    run: &dyn Fn(&[String]) -> Result<String, String>,
) -> Result<Vec<String>, String> {
    let mut done = Vec::new();
    for step in steps {
        match &step.write {
            Some((file, text)) => std::fs::write(file, text).map_err(|e| e.to_string()),
            None => run(&step.argv).map(drop),
        }
        .map_err(|e| format!("{}: {e}", step.what))?;
        done.push(format!("{}: ok", step.what));
    }
    Ok(done)
}

pub fn command(argv: &[String]) -> Result<String, String> {
    let (program, args) = argv.split_first().ok_or("an empty command")?;
    let output = std::process::Command::new(program)
        .args(args)
        .output()
        .map_err(|e| format!("{program}: {e}"))?;
    if output.status.success() {
        Ok(String::from_utf8_lossy(&output.stdout).into_owned())
    } else {
        Err(String::from_utf8_lossy(&output.stderr).trim().to_string())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use rusqlite::params;

    const FLEET: &str = "lab";

    fn sha(bytes: &[u8]) -> String {
        Sha256::digest(bytes)
            .iter()
            .map(|b| format!("{b:02x}"))
            .collect()
    }

    fn state(dir: &Path) -> rusqlite::Connection {
        for sub in ["luggage", "parcels/att-1"] {
            std::fs::create_dir_all(dir.join(sub)).unwrap();
        }
        let db = store::open(&dir.join("journal.sqlite"), FLEET).unwrap();
        for n in 1..=3 {
            db.execute(
                "INSERT INTO passengers (id, principal, idempotency_key, request, trip_id, created_ms) VALUES (?1, 'ci', ?1, '{}', ?2, 1)",
                params![format!("passenger-{n}"), format!("att-{n}")],
            )
            .unwrap();
            db.execute(
                "INSERT INTO trips (id, ticket_id, number, state, created_ms, updated_ms) VALUES (?1, ?2, 1, 'queued', 1, 1)",
                params![format!("att-{n}"), format!("passenger-{n}")],
            )
            .unwrap();
        }
        let parcel = b"parcel bytes";
        let parcel_sha = sha(parcel);
        std::fs::write(dir.join("parcels/att-1").join(&parcel_sha), parcel).unwrap();
        db.execute(
            "INSERT INTO parcels (trip_id, id, name, size, sha256) VALUES ('att-1', 'a1', 'out.txt', 14, ?1)",
            [&parcel_sha],
        )
        .unwrap();
        std::fs::write(dir.join("luggage/abc.json"), b"{}").unwrap();
        std::fs::write(dir.join("luggage/abc.tar.zst"), b"luggage").unwrap();
        db.execute(
            "INSERT INTO luggage (digest, bytes, created_ms) VALUES ('abc', 8, 1)",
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
        let manifest = take(&live, &live, &target, FLEET, 5_000).unwrap();
        drop(db);
        assert_eq!(manifest.passenger_count, 3);
        assert_eq!(manifest.fleet, FLEET);
        assert_eq!(manifest.created_ms, 5_000);
        let names: Vec<&str> = manifest.files.keys().map(String::as_str).collect();
        assert!(names.contains(&"journal.sqlite"));
        assert!(names.contains(&"runner.key"));
        assert!(names.contains(&"tokens.json"));
        assert!(names.contains(&"luggage/abc.json"));
        assert!(names.contains(&"luggage/abc.tar.zst"));
        assert!(names.iter().any(|n| n.starts_with("parcels/att-1/")));
        assert_eq!(manifest.files["runner.key"], sha(b"secret key"));
        let on_disk: Manifest =
            serde_json::from_slice(&std::fs::read(target.join("manifest.json")).unwrap()).unwrap();
        assert_eq!(on_disk, manifest);
    }

    #[test]
    fn the_drill_restores_a_backup_in_a_scratch_directory_and_counts_the_passengers() {
        let root = tempfile::tempdir().unwrap();
        let live = root.path().join("state");
        let _db = state(&live);
        let target = root.path().join("copies").join(dir_name(7_000));
        let manifest = take(&live, &live, &target, FLEET, 7_000).unwrap();
        let scratch = root.path().join("scratch");
        let report = drill(&target, &scratch).unwrap();
        assert_eq!(report.passenger_count, 3);
        assert_eq!(report.files_checked, manifest.files.len());
        assert!(live.join("journal.sqlite").exists());
    }

    #[test]
    fn a_flipped_byte_in_a_backed_up_file_fails_the_drill() {
        let root = tempfile::tempdir().unwrap();
        let live = root.path().join("state");
        let _db = state(&live);
        let target = root.path().join("copies").join(dir_name(9_000));
        take(&live, &live, &target, FLEET, 9_000).unwrap();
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
        take(&live, &live, &target, FLEET, 11_000).unwrap();
        std::fs::remove_file(target.join("tokens.json")).unwrap();
        let err = drill(&target, &root.path().join("scratch-a")).unwrap_err();
        assert!(err.message.contains("tokens.json"), "{}", err.message);

        let other = root.path().join("copies").join(dir_name(12_000));
        take(&live, &live, &other, FLEET, 12_000).unwrap();
        let journal = other.join("journal.sqlite");
        let mut bytes = std::fs::read(&journal).unwrap();
        bytes.truncate(bytes.len() / 2);
        std::fs::write(&journal, bytes).unwrap();
        assert!(drill(&other, &root.path().join("scratch-b")).is_err());
    }

    #[test]
    fn the_drill_refuses_a_passenger_count_that_does_not_match_the_manifest() {
        let root = tempfile::tempdir().unwrap();
        let live = root.path().join("state");
        let _db = state(&live);
        let target = root.path().join("copies").join(dir_name(13_000));
        let mut manifest = take(&live, &live, &target, FLEET, 13_000).unwrap();
        manifest.passenger_count = 99;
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

    fn settings(to: &Path) -> Backup {
        Backup {
            to: to.to_path_buf(),
            every: "15m".into(),
            keep: 2,
            drill_image: None,
        }
    }

    #[test]
    fn a_backup_of_a_coordinator_with_a_blob_dir_restores_its_passenger_output_671() {
        let root = tempfile::tempdir().unwrap();
        let live = root.path().join("state");
        let blobs = root.path().join("blobs");
        let db = state(&live);
        std::fs::create_dir_all(&blobs).unwrap();
        for sub in ["luggage", "parcels"] {
            std::fs::rename(live.join(sub), blobs.join(sub)).unwrap();
        }
        let chunk = busfactory_depot_core::report::LogChunk {
            seq: 1,
            stream: busfactory_depot_core::report::LogStream::Stdout,
            data: "kept\n".into(),
            at_ms: 1,
        };
        store::add_log(&db, &blobs, "att-1", &chunk).unwrap();
        let target = root.path().join("copies").join(dir_name(30_000));
        let manifest = take(&live, &blobs, &target, FLEET, 30_000).unwrap();
        assert!(manifest.files.contains_key("logs/att-1.jsonl"));
        assert!(manifest.files.contains_key("luggage/abc.tar.zst"));
        assert!(!live.join("logs").exists());

        let fresh = root.path().join("fresh");
        restore(&target, &fresh).unwrap();
        let restored = store::open(&fresh.join("journal.sqlite"), FLEET).unwrap();
        let (chunks, _, _) = store::logs(&restored, &fresh, "att-1", 0, usize::MAX).unwrap();
        assert_eq!(chunks.len(), 1);
        assert_eq!(chunks[0].data, "kept\n");
        assert!(fresh.join("luggage/abc.tar.zst").is_file());
        assert!(fresh.join("parcels/att-1").is_dir());
    }

    fn quiet(_: &[String]) -> Result<String, String> {
        Ok(String::new())
    }

    #[test]
    fn a_restore_puts_the_backup_in_place_and_sets_the_old_files_aside() {
        let root = tempfile::tempdir().unwrap();
        let live = root.path().join("state");
        let _db = state(&live);
        let target = root.path().join("copies").join(dir_name(20_000));
        take(&live, &live, &target, FLEET, 20_000).unwrap();

        let fresh = root.path().join("fresh");
        let report = restore(&target, &fresh).unwrap();
        assert_eq!(report.passenger_count, 3);
        assert!(fresh.join("runner.key").exists());
        let db = store::open(&fresh.join("journal.sqlite"), FLEET).unwrap();
        let passengers: i64 = db
            .query_row("SELECT COUNT(*) FROM passengers", [], |r| r.get(0))
            .unwrap();
        assert_eq!(passengers, 3);
        drop(db);

        restore(&target, &fresh).unwrap();
        assert!(fresh.join("journal.sqlite.superseded").exists());
        assert!(fresh.join("runner.key.superseded").exists());
    }

    #[test]
    fn a_restore_refuses_a_damaged_backup_and_touches_nothing() {
        let root = tempfile::tempdir().unwrap();
        let live = root.path().join("state");
        let _db = state(&live);
        let target = root.path().join("copies").join(dir_name(21_000));
        take(&live, &live, &target, FLEET, 21_000).unwrap();
        std::fs::write(target.join("runner.key"), b"tampered").unwrap();
        let fresh = root.path().join("fresh");
        std::fs::create_dir_all(&fresh).unwrap();
        std::fs::write(fresh.join("runner.key"), b"mine").unwrap();
        assert!(restore(&target, &fresh).is_err());
        assert_eq!(std::fs::read(fresh.join("runner.key")).unwrap(), b"mine");
        assert!(!fresh.join("runner.key.superseded").exists());
    }

    #[test]
    fn the_status_reads_the_newest_backup_and_the_last_drill_results() {
        let root = tempfile::tempdir().unwrap();
        assert_eq!(status(root.path()), Status::default());
        for ms in [1_000u64, 5_000, 3_000] {
            std::fs::create_dir_all(root.path().join(dir_name(ms))).unwrap();
        }
        assert_eq!(status(root.path()).last_backup_ms, Some(5_000));
        assert_eq!(
            latest(root.path()).unwrap(),
            root.path().join(dir_name(5_000))
        );

        let ok = Ok(DrillReport {
            passenger_count: 1,
            files_checked: 1,
        });
        record_drill(root.path(), 6_000, &ok).unwrap();
        let bad: Result<DrillReport, DepotError> =
            Err(DepotError::new(ErrorCode::Internal, "digest"));
        record_drill(root.path(), 9_000, &bad).unwrap();
        let s = status(root.path());
        assert_eq!(s.last_drill_ms, Some(9_000));
        assert_eq!(s.last_drill_ok, Some(false));
        assert_eq!(s.last_passing_drill_ms, Some(6_000));
    }

    #[test]
    fn the_drill_container_has_no_socket_no_network_and_a_read_only_backup() {
        let args = drill_container_args("busfactory-depot:1", Path::new("/mnt/copies/backup-1"));
        assert_eq!(args[0], "run");
        assert!(args.contains(&"--rm".to_string()));
        let at = |flag: &str| args.iter().position(|a| a == flag).unwrap();
        assert_eq!(args[at("--network") + 1], "none");
        assert!(args.contains(&"--read-only".to_string()));
        let mounts: Vec<&String> = args
            .iter()
            .enumerate()
            .filter(|(_, a)| a.as_str() == "-v")
            .map(|(i, _)| &args[i + 1])
            .collect();
        assert_eq!(mounts, ["/mnt/copies/backup-1:/backup:ro"]);
        assert!(args.iter().all(|a| !a.contains("docker.sock")));
        let image = args.iter().position(|a| a == "busfactory-depot:1").unwrap();
        assert_eq!(
            &args[image + 1..],
            [
                "busfactory",
                "depot",
                "backup-drill",
                "/backup",
                "--scratch",
                "/scratch"
            ]
        );
        assert!(args.contains(&"--tmpfs".to_string()));
    }

    #[test]
    fn a_cycle_backs_up_prunes_and_drills_in_process_without_an_image() {
        let root = tempfile::tempdir().unwrap();
        let live = root.path().join("state");
        let _db = state(&live);
        let to = root.path().join("copies");
        let s = settings(&to);
        let first = cycle(&live, &live, &s, FLEET, 1_000, &quiet).unwrap();
        assert_eq!(first.backup, dir_name(1_000));
        assert_eq!(first.drilled, Some(true));
        cycle(&live, &live, &s, FLEET, 1_000 + 900_000, &quiet).unwrap();
        let third = cycle(&live, &live, &s, FLEET, 1_000 + 1_800_000, &quiet).unwrap();
        assert_eq!(third.pruned, [dir_name(1_000)]);
        assert_eq!(third.drilled, None);
        let st = status(&to);
        assert_eq!(st.last_backup_ms, Some(1_000 + 1_800_000));
        assert_eq!(st.last_passing_drill_ms, Some(1_000));
        let daily = cycle(&live, &live, &s, FLEET, 1_000 + 86_400_000 + 1, &quiet).unwrap();
        assert_eq!(daily.drilled, Some(true));
    }

    #[test]
    fn a_cycle_with_an_image_drills_in_a_container_and_records_a_failure() {
        let root = tempfile::tempdir().unwrap();
        let live = root.path().join("state");
        let _db = state(&live);
        let mut s = settings(&root.path().join("copies"));
        s.drill_image = Some("busfactory-depot:1".into());
        let failing = |args: &[String]| -> Result<String, String> {
            assert!(args.contains(&"busfactory-depot:1".to_string()));
            Err("the drill said no".into())
        };
        let report = cycle(&live, &live, &s, FLEET, 2_000, &failing).unwrap();
        assert_eq!(report.drilled, Some(false));
        let st = status(&s.to);
        assert_eq!(st.last_drill_ok, Some(false));
        assert_eq!(st.last_passing_drill_ms, None);
    }

    #[test]
    fn the_failover_plan_lists_every_step_in_order_and_dry_run_runs_none() {
        let plan = Failover {
            target_host: "mars".into(),
            old_host: Some("higara".into()),
            unit: "depot".into(),
            state_dir: "/var/lib/depot/state".into(),
            restore_dir: "/var/lib/depot/restore".into(),
            new_url: "https://mars:8787".into(),
            pointer_file: Some("/srv/depot/coordinator.url".into()),
        };
        let steps = failover_plan(&plan, Path::new("/mnt/copies/backup-7"));
        let whats: Vec<&str> = steps.iter().map(|s| s.what.as_str()).collect();
        assert_eq!(
            whats,
            [
                "verify the latest backup restores",
                "stop the old coordinator",
                "copy the backup to the target",
                "restore it into the state directory",
                "start the coordinator on the target",
                "publish the new coordinator address",
            ]
        );
        assert_eq!(
            steps[0].argv,
            [
                "busfactory",
                "depot",
                "backup-drill",
                "/mnt/copies/backup-7"
            ]
        );
        assert!(steps[1].argv.contains(&"higara".to_string()));
        assert!(steps[1].argv.last().unwrap().contains("stop"));
        assert!(steps[2]
            .argv
            .iter()
            .any(|a| a == "mars:/var/lib/depot/restore/"));
        assert!(steps[3].argv.last().unwrap().contains("backup-restore"));
        assert_eq!(
            steps[5].write,
            Some((
                "/srv/depot/coordinator.url".to_string(),
                "https://mars:8787\n".to_string()
            ))
        );
        assert!(steps[5].argv.is_empty());

        let bare = Failover {
            old_host: None,
            pointer_file: None,
            ..plan
        };
        let whats: Vec<String> = failover_plan(&bare, Path::new("/b"))
            .into_iter()
            .map(|s| s.what)
            .collect();
        assert_eq!(whats.len(), 4);
        assert!(!whats
            .iter()
            .any(|w| w.contains("stop") || w.contains("publish")));
    }

    fn hostile() -> Failover {
        Failover {
            target_host: "-oProxyCommand=touch /tmp/pwned".into(),
            old_host: Some("old".into()),
            unit: "depot; reboot".into(),
            state_dir: "/var/lib/d s; rm -rf /x".into(),
            restore_dir: "/r'; id; '".into(),
            new_url: "https://x'; touch /tmp/pwned; '".into(),
            pointer_file: Some("/srv/url'; id; '".into()),
        }
    }

    #[test]
    fn the_pointer_is_written_by_the_program_and_never_by_a_shell() {
        let steps = failover_plan(&hostile(), Path::new("/b"));
        let pointer = steps.last().unwrap();
        assert_eq!(
            pointer.write,
            Some((
                "/srv/url'; id; '".to_string(),
                "https://x'; touch /tmp/pwned; '\n".to_string()
            ))
        );
        assert!(pointer.argv.is_empty());
        assert!(!steps
            .iter()
            .any(|s| s.argv.first().is_some_and(|a| a == "sh")));
    }

    #[test]
    fn remote_steps_end_the_options_and_quote_every_word_the_far_shell_sees() {
        let steps = failover_plan(&hostile(), Path::new("/b"));
        for step in steps
            .iter()
            .filter(|s| s.argv.first().is_some_and(|a| a == "ssh"))
        {
            assert_eq!(step.argv[1], "--", "{step:?}");
            assert_eq!(step.argv.len(), 4, "host and one command string: {step:?}");
        }
        let restore = steps
            .iter()
            .find(|s| s.what.contains("restore it"))
            .unwrap();
        let remote = restore.argv.last().unwrap();
        assert!(remote.contains("'/var/lib/d s; rm -rf /x'"), "{remote}");
        assert!(remote.contains("'/r'\\''; id; '\\'''"), "{remote}");
        let start = steps.iter().find(|s| s.what.contains("start the")).unwrap();
        assert!(start.argv.last().unwrap().contains("'depot; reboot'"));
        let copy = steps.iter().find(|s| s.what.contains("copy")).unwrap();
        let dashes = copy.argv.iter().position(|a| a == "--").unwrap();
        assert!(copy.argv.contains(&"-s".to_string()));
        assert!(copy.argv[..dashes]
            .iter()
            .all(|a| a == "rsync" || a.starts_with('-')));
        assert!(copy.argv[dashes + 1..]
            .iter()
            .any(|a| a.starts_with("-oProxyCommand")));
    }

    #[test]
    fn quoting_survives_a_single_quote() {
        assert_eq!(sh_quote("a'b"), "'a'\\''b'");
        assert_eq!(sh_quote("plain"), "'plain'");
    }

    #[test]
    fn steps_stop_at_the_first_failure() {
        let steps: Vec<Step> = ["a", "b", "c"]
            .iter()
            .map(|n| Step {
                what: n.to_string(),
                argv: vec![n.to_string()],
                write: None,
            })
            .collect();
        let seen = std::cell::RefCell::new(Vec::new());
        let run = |argv: &[String]| -> Result<String, String> {
            seen.borrow_mut().push(argv[0].clone());
            if argv[0] == "b" {
                Err("boom".into())
            } else {
                Ok("fine".into())
            }
        };
        let err = run_steps(&steps, &run).unwrap_err();
        assert!(err.contains("b") && err.contains("boom"));
        assert_eq!(*seen.borrow(), ["a", "b"]);
        let seen2 = std::cell::RefCell::new(0);
        let ok = |_: &[String]| -> Result<String, String> {
            *seen2.borrow_mut() += 1;
            Ok("x".into())
        };
        assert_eq!(run_steps(&steps, &ok).unwrap().len(), 3);
    }

    #[test]
    fn doctor_reads_the_backup_directory_for_overdue_work() {
        let root = tempfile::tempdir().unwrap();
        let s = settings(root.path());
        assert_eq!(health(&s, 1_000_000).len(), 2);
        std::fs::create_dir_all(root.path().join(dir_name(900_000))).unwrap();
        let ok = Ok(DrillReport {
            passenger_count: 1,
            files_checked: 1,
        });
        record_drill(root.path(), 950_000, &ok).unwrap();
        assert!(health(&s, 1_000_000).is_empty());
        let late = health(&s, 900_000 + 1_900_000);
        assert_eq!(late.len(), 1);
        assert!(late[0].contains("backup"));
    }
}
