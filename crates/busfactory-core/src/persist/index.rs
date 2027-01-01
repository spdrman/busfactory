//! `index.sqlite` (07 section 2.3): sessions and runs for `session list` and `session show`, and
//! the `memory_fts` tables. A cache: every row is rebuilt from the session directories, so
//! deleting the file loses nothing.
//!
//! SQLite does the locking between busfactory processes (WAL, busy timeout 5 s). The file is opened
//! only when something needs it.

use std::fs;
use std::io;
use std::path::{Path, PathBuf};
use std::time::Duration;

use rusqlite::{params, Connection, TransactionBehavior};
use serde_json::{json, Value};

use super::fs::{create_private_dir, free_bytes, no_space_left};
use super::session::{read_runs, SessionMeta};
use super::transcript::RunMeta;
use crate::state::SCHEMA as SESSION_SCHEMA;

pub const BUSY_TIMEOUT: Duration = Duration::from_secs(5);

const VERSION: i64 = 1;

const SCHEMA: &str = "
CREATE TABLE IF NOT EXISTS sessions (id TEXT PRIMARY KEY, started_at TEXT, ended_at TEXT, cwd TEXT,
    topic TEXT, lead_driver TEXT, outcome TEXT, cost_usd REAL, shifts INTEGER);
CREATE TABLE IF NOT EXISTS runs (id TEXT PRIMARY KEY, session_id TEXT, parent_id TEXT, driver TEXT,
    role TEXT, model TEXT, account TEXT, status TEXT, started_at TEXT, ended_at TEXT, turns INTEGER,
    input_tokens INTEGER, output_tokens INTEGER, cost_usd REAL, summary_head TEXT);
CREATE VIRTUAL TABLE IF NOT EXISTS memory_fts USING fts5(path, scope, kind, content,
    tokenize = 'porter unicode61');
CREATE TABLE IF NOT EXISTS memory_files (path TEXT PRIMARY KEY, scope TEXT, kind TEXT, mtime INTEGER,
    hash TEXT);
";

pub(crate) fn index_failure(path: &Path, e: &rusqlite::Error, free: Option<u64>) -> io::Error {
    const LOW_FREE: u64 = 1 << 30;
    let write_failed = matches!(
        e.sqlite_error_code(),
        Some(rusqlite::ErrorCode::DiskFull)
            | Some(rusqlite::ErrorCode::SystemIoFailure)
            | Some(rusqlite::ErrorCode::CannotOpen)
    );
    let short_of_room = free.is_some_and(|f| f < LOW_FREE);
    let full = matches!(e.sqlite_error_code(), Some(rusqlite::ErrorCode::DiskFull))
        || (write_failed && short_of_room);
    if full {
        let folder = path.parent().unwrap_or(path);
        return io::Error::new(io::ErrorKind::StorageFull, no_space_left(folder, free));
    }
    io::Error::other(format!("{}: {e}", path.display()))
}

pub(crate) fn io_err(e: rusqlite::Error) -> io::Error {
    io::Error::other(format!("index.sqlite: {e}"))
}

fn remove_unusable_sidecars(path: &Path, why: &rusqlite::Error) {
    let dead = matches!(
        why.sqlite_error_code(),
        Some(
            rusqlite::ErrorCode::CannotOpen
                | rusqlite::ErrorCode::DiskFull
                | rusqlite::ErrorCode::SystemIoFailure
        )
    );
    if !dead {
        return;
    }
    const SHM_HEADER: u64 = 32 * 1024;
    let side = |suffix: &str| {
        let mut name = path.as_os_str().to_owned();
        name.push(suffix);
        PathBuf::from(name)
    };
    let len = |p: &Path| {
        fs::metadata(p)
            .ok()
            .filter(|m| m.is_file())
            .map(|m| m.len())
    };
    let (wal, shm) = (side("-wal"), side("-shm"));
    let shm_unusable = len(&shm).is_none_or(|n| n < SHM_HEADER);
    if shm_unusable && len(&wal) == Some(0) {
        let _ = fs::remove_file(&wal);
    }
    if len(&shm).is_some_and(|n| n < SHM_HEADER) {
        let _ = fs::remove_file(&shm);
    }
}

fn prepare(conn: &mut Connection) -> rusqlite::Result<()> {
    let version =
        |conn: &Connection| conn.query_row("PRAGMA user_version", [], |r| r.get::<_, i64>(0));
    if version(conn)? != VERSION {
        let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
        if version(&tx)? != VERSION {
            tx.execute_batch(
                "DROP TABLE IF EXISTS memory_fts; DROP TABLE IF EXISTS memory_files;
                 DROP TABLE IF EXISTS runs; DROP TABLE IF EXISTS sessions;",
            )?;
            tx.execute_batch(SCHEMA)?;
            tx.pragma_update(None, "user_version", VERSION)?;
        }
        tx.commit()?;
    }
    conn.execute_batch(SCHEMA)
}

fn connect(path: &Path) -> rusqlite::Result<Connection> {
    let mut conn = Connection::open(path)?;
    conn.busy_timeout(BUSY_TIMEOUT)?;
    conn.execute_batch("PRAGMA journal_mode=WAL;")?;
    prepare(&mut conn)?;
    Ok(conn)
}

fn current_sessions(
    sessions_dir: &Path,
) -> io::Result<impl Iterator<Item = (PathBuf, SessionMeta)>> {
    Ok(fs::read_dir(sessions_dir)?.flatten().filter_map(|e| {
        let meta = SessionMeta::read(&e.path()).ok()?;
        (meta.schema_version >= SESSION_SCHEMA).then(|| (e.path(), meta))
    }))
}

/// One driver's track record (H1.5): shifts counted by status, with the turns and cost they used.
/// Runs that ended some other way (cancelled, denied, still going) count in `runs` only.
#[derive(Clone, Copy, PartialEq, Debug, Default)]
pub struct DriverStats {
    pub shifts: u32,
    pub completed: u32,
    pub partial: u32,
    pub failed: u32,
    pub turns: u64,
    pub cost_usd: f64,
}

pub struct Index {
    conn: Connection,
}

impl Index {
    /// The connection, for `continuity::recall`, which keeps the memory queries next to the
    /// trait they implement.
    pub(crate) fn conn_mut(&mut self) -> &mut Connection {
        &mut self.conn
    }

    pub(crate) fn conn(&self) -> &Connection {
        &self.conn
    }

    pub fn open(path: &Path) -> io::Result<Self> {
        if let Some(dir) = path.parent() {
            create_private_dir(dir)?;
        }
        let fail = |e: rusqlite::Error| {
            remove_unusable_sidecars(path, &e);
            index_failure(path, &e, free_bytes(path))
        };
        let damaged = |e: &rusqlite::Error| {
            matches!(
                e.sqlite_error_code(),
                Some(rusqlite::ErrorCode::NotADatabase | rusqlite::ErrorCode::DatabaseCorrupt)
            )
        };
        let conn = match connect(path) {
            Err(e) if damaged(&e) => match connect(path) {
                Err(e) if damaged(&e) => {
                    let aside = |n: u32| {
                        let mut name = path.as_os_str().to_owned();
                        name.push(".damaged");
                        if n > 0 {
                            name.push(format!(".{n}"));
                        }
                        PathBuf::from(name)
                    };
                    let free = (0..).map(aside).find(|p| !p.exists()).unwrap();
                    fs::rename(path, free)?;
                    for side in ["-wal", "-shm"] {
                        let mut name = path.as_os_str().to_owned();
                        name.push(side);
                        let _ = fs::remove_file(name);
                    }
                    connect(path).map_err(fail)?
                }
                other => other.map_err(fail)?,
            },
            other => other.map_err(fail)?,
        };
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            fs::set_permissions(path, fs::Permissions::from_mode(0o600))?;
        }
        Ok(Self { conn })
    }

    /// An index that lives in memory only: nothing on disk is created or changed, so a read-only
    /// caller can `rebuild` or `sync` it and ask, and the file on disk stays as it is.
    pub fn in_memory() -> io::Result<Self> {
        let mut conn = Connection::open_in_memory().map_err(io_err)?;
        prepare(&mut conn).map_err(io_err)?;
        Ok(Self { conn })
    }

    /// Replaces the rows of one session.
    pub fn upsert(&mut self, s: &SessionMeta, shifts: &[RunMeta]) -> io::Result<()> {
        let cost: f64 = shifts.iter().map(|r| r.cost_usd).sum();
        let tx = self.conn.transaction().map_err(io_err)?;
        tx.execute("DELETE FROM runs WHERE session_id = ?1", [&s.id])
            .map_err(io_err)?;
        tx.execute(
            "INSERT OR REPLACE INTO sessions VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9)",
            params![
                s.id,
                s.started,
                s.ended,
                s.cwd.to_string_lossy(),
                s.topic,
                s.lead,
                s.outcome,
                cost,
                shifts.len() as i64
            ],
        )
        .map_err(io_err)?;
        for r in shifts {
            tx.execute(
                "INSERT OR REPLACE INTO runs VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14, ?15)",
                params![
                    r.id,
                    s.id,
                    r.parent_id,
                    r.driver,
                    r.role,
                    r.model,
                    r.account,
                    r.status,
                    r.started_at,
                    r.ended_at,
                    r.turns,
                    r.input_tokens as i64,
                    r.output_tokens as i64,
                    r.cost_usd,
                    r.summary_head
                ],
            )
            .map_err(io_err)?;
        }
        tx.commit().map_err(io_err)
    }

    /// What the `runs` table holds for `driver`: its newest `last` shifts, counted by status. Only
    /// counts, sums and the status word are read, never a shift's summary.
    pub fn driver_stats(&self, driver: &str, last: u32) -> io::Result<DriverStats> {
        let mut stmt = self
            .conn
            .prepare(
                "SELECT status, turns, cost_usd FROM runs WHERE driver = ?1
                 ORDER BY started_at DESC, id DESC LIMIT ?2",
            )
            .map_err(io_err)?;
        let rows = stmt
            .query_map(params![driver, last], |r| {
                Ok((
                    r.get::<_, String>(0)?,
                    r.get::<_, i64>(1)?,
                    r.get::<_, f64>(2)?,
                ))
            })
            .map_err(io_err)?;
        let mut s = DriverStats::default();
        for row in rows {
            let (status, turns, cost) = row.map_err(io_err)?;
            s.shifts += 1;
            s.turns += turns.max(0) as u64;
            s.cost_usd += cost;
            match status.as_str() {
                "completed" => s.completed += 1,
                "partial" => s.partial += 1,
                "failed" => s.failed += 1,
                _ => {}
            }
        }
        Ok(s)
    }

    pub fn forget(&mut self, id: &str) -> io::Result<()> {
        let tx = self.conn.transaction().map_err(io_err)?;
        tx.execute("DELETE FROM runs WHERE session_id = ?1", [id])
            .map_err(io_err)?;
        tx.execute("DELETE FROM sessions WHERE id = ?1", [id])
            .map_err(io_err)?;
        tx.commit().map_err(io_err)
    }

    /// Drops every session and run row and reads them again from `sessions_dir`. Returns how
    /// many sessions were found.
    pub fn rebuild(&mut self, sessions_dir: &Path) -> io::Result<usize> {
        self.conn
            .execute_batch("DELETE FROM runs; DELETE FROM sessions;")
            .map_err(io_err)?;
        let mut found = 0;
        for (dir, meta) in current_sessions(sessions_dir)? {
            self.upsert(&meta, &read_runs(&dir))?;
            found += 1;
        }
        Ok(found)
    }

    /// Whether the index holds as many sessions as `sessions_dir` has that this release reads. A
    /// session an older release wrote is not counted, so it never makes the index look stale.
    pub fn matches(&self, sessions_dir: &Path) -> io::Result<bool> {
        let on_disk = current_sessions(sessions_dir).map_or(0, Iterator::count);
        let indexed: i64 = self
            .conn
            .query_row("SELECT count(*) FROM sessions", [], |r| r.get(0))
            .map_err(io_err)?;
        Ok(i64::try_from(on_disk).is_ok_and(|n| n == indexed))
    }

    /// `[{id, started_at, ended_at, topic, runs, outcome, cost_usd}]`, newest first (06
    /// section 4).
    pub fn list(&self) -> io::Result<Vec<Value>> {
        let mut stmt = self
            .conn
            .prepare(
                "SELECT id, started_at, ended_at, topic, shifts, outcome, cost_usd FROM sessions
                 ORDER BY started_at DESC, id DESC",
            )
            .map_err(io_err)?;
        let rows = stmt
            .query_map([], |r| {
                Ok(json!({
                    "id": r.get::<_, String>(0)?,
                    "started_at": r.get::<_, Option<String>>(1)?,
                    "ended_at": r.get::<_, Option<String>>(2)?,
                    "topic": r.get::<_, Option<String>>(3)?,
                    "runs": r.get::<_, i64>(4)?,
                    "outcome": r.get::<_, Option<String>>(5)?,
                    "cost_usd": r.get::<_, f64>(6)?,
                }))
            })
            .map_err(io_err)?;
        rows.collect::<Result<_, _>>().map_err(io_err)
    }

    /// `{session, runs: [{id, driver, status, turns, usage}]}` for one session.
    pub fn show(&self, id: &str) -> io::Result<Option<Value>> {
        let Some(session) = self.list()?.into_iter().find(|s| s["id"] == id) else {
            return Ok(None);
        };
        let mut stmt = self
            .conn
            .prepare(
                "SELECT id, driver, status, turns, input_tokens, output_tokens, cost_usd FROM runs
                 WHERE session_id = ?1 ORDER BY id",
            )
            .map_err(io_err)?;
        let runs = stmt
            .query_map([id], |r| {
                Ok(json!({
                    "id": r.get::<_, String>(0)?,
                    "driver": r.get::<_, String>(1)?,
                    "status": r.get::<_, String>(2)?,
                    "turns": r.get::<_, i64>(3)?,
                    "usage": {
                        "input_tokens": r.get::<_, i64>(4)?,
                        "output_tokens": r.get::<_, i64>(5)?,
                        "cost_usd": r.get::<_, f64>(6)?,
                    },
                }))
            })
            .map_err(io_err)?
            .collect::<Result<Vec<_>, _>>()
            .map_err(io_err)?;
        Ok(Some(json!({ "session": session, "runs": runs })))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ids::SessionId;

    /// RUSTSEC-2026-0459 is fixed in the SQLite 3.54.0 that `libsqlite3-sys` 0.39 bundles.
    #[test]
    fn bundled_sqlite_is_at_least_3_54() {
        let conn = Connection::open_in_memory().unwrap();
        let version: String = conn
            .query_row("SELECT sqlite_version()", [], |r| r.get(0))
            .unwrap();
        let parts: Vec<u32> = version.split('.').map(|p| p.parse().unwrap()).collect();
        assert!(
            parts[..2] >= [3, 54][..],
            "bundled SQLite {version} is older than 3.54.0"
        );
    }

    fn sqlite(code: i32) -> rusqlite::Error {
        rusqlite::Error::SqliteFailure(rusqlite::ffi::Error::new(code), None)
    }

    #[test]
    fn a_full_disk_says_so_and_names_the_folder_and_the_free_space_915() {
        let at = Path::new("/home/u/.local/share/busfactory/index.sqlite");
        for code in [13, 10] {
            let e = index_failure(at, &sqlite(code), Some(642 << 20));
            let said = e.to_string();
            assert!(
                said.contains("no space left on the disk holding /home/u/.local/share/busfactory"),
                "{code}: {said}"
            );
            assert!(said.contains("642.0 MiB free"), "{code}: {said}");
            assert!(!said.contains("disk I/O error"), "{code}: {said}");
        }
    }

    #[test]
    fn an_io_error_on_a_disk_with_room_is_not_called_a_full_disk_915() {
        let at = Path::new("/home/u/.local/share/busfactory/index.sqlite");
        let said = index_failure(at, &sqlite(10), Some(500 << 30)).to_string();
        assert!(
            said.contains("/home/u/.local/share/busfactory/index.sqlite"),
            "{said}"
        );
        assert!(!said.contains("no space left"), "{said}");
    }

    #[test]
    fn a_failed_open_names_the_whole_path_915() {
        let tmp = tempfile::tempdir().unwrap();
        let at = tmp.path().join("index.sqlite");
        fs::create_dir(&at).unwrap();
        let e = Index::open(&at).err().unwrap();
        assert!(e.to_string().contains(at.to_str().unwrap()), "{e}");
    }

    #[test]
    fn a_failed_open_removes_the_empty_wal_and_shm_it_left_915() {
        let tmp = tempfile::tempdir().unwrap();
        let at = tmp.path().join("index.sqlite");
        fs::create_dir(&at).unwrap();
        let wal = tmp.path().join("index.sqlite-wal");
        let shm = tmp.path().join("index.sqlite-shm");
        fs::write(&wal, "").unwrap();
        fs::write(&shm, "abc").unwrap();
        assert!(Index::open(&at).is_err());
        assert!(!wal.exists() && !shm.exists());
    }

    #[test]
    fn a_busy_or_locked_open_leaves_every_sidecar_alone_915() {
        for code in [5, 6] {
            let tmp = tempfile::tempdir().unwrap();
            let at = tmp.path().join("index.sqlite");
            let wal = tmp.path().join("index.sqlite-wal");
            let shm = tmp.path().join("index.sqlite-shm");
            fs::write(&wal, "").unwrap();
            fs::write(&shm, "abc").unwrap();
            remove_unusable_sidecars(&at, &sqlite(code));
            assert!(wal.exists() && shm.exists(), "{code}");
        }
    }

    #[test]
    fn a_database_another_connection_holds_keeps_its_empty_wal_and_shm_915() {
        let tmp = tempfile::tempdir().unwrap();
        let at = tmp.path().join("index.sqlite");
        let held = Index::open(&at).unwrap();
        held.conn()
            .execute_batch("PRAGMA wal_checkpoint(TRUNCATE)")
            .unwrap();
        let wal = tmp.path().join("index.sqlite-wal");
        let shm = tmp.path().join("index.sqlite-shm");
        assert_eq!(fs::metadata(&wal).unwrap().len(), 0);
        assert!(fs::metadata(&shm).unwrap().len() >= 32 * 1024);
        remove_unusable_sidecars(&at, &sqlite(10));
        assert!(wal.exists() && shm.exists());
        drop(held);
    }

    #[test]
    fn a_failed_open_keeps_a_wal_that_holds_data_915() {
        let tmp = tempfile::tempdir().unwrap();
        let at = tmp.path().join("index.sqlite");
        fs::create_dir(&at).unwrap();
        let wal = tmp.path().join("index.sqlite-wal");
        fs::write(&wal, vec![1u8; 4096]).unwrap();
        assert!(Index::open(&at).is_err());
        assert!(wal.exists());
    }

    fn session(id: &str, started: &str) -> SessionMeta {
        let mut m = SessionMeta::new(
            SessionId::new(),
            started.into(),
            Some("t".into()),
            "/p".into(),
            "lead",
        );
        m.id = id.into();
        m
    }

    fn run(id: &str, cost: f64) -> RunMeta {
        RunMeta {
            id: id.into(),
            driver: "explore".into(),
            status: "completed".into(),
            turns: 2,
            input_tokens: 400,
            output_tokens: 20,
            cost_usd: cost,
            ..RunMeta::default()
        }
    }

    #[test]
    fn driver_stats_count_the_newest_runs_of_one_driver_by_status() {
        let dir = tempfile::tempdir().unwrap();
        let mut idx = Index::open(&dir.path().join("i.sqlite")).unwrap();
        let at = |n: u32, status: &str, driver: &str| RunMeta {
            started_at: format!("2026-11-0{n}T00:00:00.000Z"),
            status: status.into(),
            driver: driver.into(),
            ..run(&format!("R{n}{driver}"), 0.5)
        };
        let shifts = [
            at(1, "failed", "scribe"),
            at(2, "completed", "scribe"),
            at(3, "partial", "scribe"),
            at(4, "cancelled", "scribe"),
            at(5, "completed", "scribe"),
            at(5, "completed", "other"),
        ];
        idx.upsert(&session("S1", "2026-11-01T00:00:00.000Z"), &shifts)
            .unwrap();
        let all = idx.driver_stats("scribe", 20).unwrap();
        assert_eq!(
            (all.shifts, all.completed, all.partial, all.failed),
            (5, 2, 1, 1)
        );
        assert_eq!((all.turns, all.cost_usd), (10, 2.5));
        let newest = idx.driver_stats("scribe", 2).unwrap();
        assert_eq!(
            (
                newest.shifts,
                newest.completed,
                newest.partial,
                newest.failed
            ),
            (2, 1, 0, 0),
            "cancelled and the newest completed"
        );
        assert_eq!(
            idx.driver_stats("nobody", 20).unwrap(),
            DriverStats::default()
        );
    }

    #[test]
    fn the_file_is_wal_with_the_07_tables_and_fts5_works() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("data/index.sqlite");
        let idx = Index::open(&path).unwrap();
        let mode: String = idx
            .conn
            .query_row("PRAGMA journal_mode", [], |r| r.get(0))
            .unwrap();
        assert_eq!(mode, "wal");
        let busy: i64 = idx
            .conn
            .query_row("PRAGMA busy_timeout", [], |r| r.get(0))
            .unwrap();
        assert_eq!(busy, 5000);
        idx.conn
            .execute(
                "INSERT INTO memory_fts VALUES ('a.md', 'user', 'memory', 'the quick brown foxes')",
                [],
            )
            .unwrap();
        let hit: String = idx
            .conn
            .query_row(
                "SELECT path FROM memory_fts WHERE memory_fts MATCH 'fox'",
                [],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(hit, "a.md", "the porter tokenizer stems foxes to fox");
        for t in ["sessions", "runs", "memory_files"] {
            idx.conn
                .query_row(&format!("SELECT count(*) FROM {t}"), [], |r| {
                    r.get::<_, i64>(0)
                })
                .unwrap();
        }
    }

    #[test]
    fn list_and_show_read_what_upsert_wrote_and_a_second_upsert_replaces_the_shifts() {
        let dir = tempfile::tempdir().unwrap();
        let mut idx = Index::open(&dir.path().join("i.sqlite")).unwrap();
        idx.upsert(
            &session("S1", "2026-11-01T00:00:00.000Z"),
            &[run("R1", 0.5), run("R2", 0.25)],
        )
        .unwrap();
        idx.upsert(&session("S2", "2026-11-02T00:00:00.000Z"), &[])
            .unwrap();
        let list = idx.list().unwrap();
        assert_eq!(list[0]["id"], "S2");
        assert_eq!(list[1]["runs"], 2);
        assert_eq!(list[1]["cost_usd"], 0.75);
        idx.upsert(
            &session("S1", "2026-11-01T00:00:00.000Z"),
            &[run("R3", 1.0)],
        )
        .unwrap();
        let shown = idx.show("S1").unwrap().unwrap();
        assert_eq!(shown["runs"].as_array().unwrap().len(), 1);
        assert_eq!(shown["runs"][0]["usage"]["input_tokens"], 400);
        assert!(idx.show("nope").unwrap().is_none());
        idx.forget("S1").unwrap();
        assert_eq!(idx.list().unwrap().len(), 1);
    }

    #[test]
    fn rebuild_reads_the_session_directories() {
        let dir = tempfile::tempdir().unwrap();
        let sessions = dir.path().join("sessions");
        let s1 = sessions.join("S1");
        fs::create_dir_all(s1.join("runs/R1")).unwrap();
        session("S1", "2026-11-01T00:00:00.000Z")
            .write(&s1)
            .unwrap();
        fs::write(
            s1.join("runs/R1/meta.json"),
            serde_json::to_string(&run("R1", 0.5)).unwrap(),
        )
        .unwrap();
        fs::create_dir_all(sessions.join("junk")).unwrap();
        let mut idx = Index::open(&dir.path().join("i.sqlite")).unwrap();
        idx.upsert(&session("GONE", "2026-10-01T00:00:00.000Z"), &[])
            .unwrap();
        assert_eq!(idx.rebuild(&sessions).unwrap(), 1);
        let list = idx.list().unwrap();
        assert_eq!(list.len(), 1);
        assert_eq!(list[0]["id"], "S1");
        assert_eq!(list[0]["runs"], 1);
    }

    fn previous_release_file(path: &Path) {
        let driver = ["ag", "ent"].concat();
        Connection::open(path)
            .unwrap()
            .execute_batch(&format!(
                "
CREATE TABLE sessions (id TEXT PRIMARY KEY, started_at TEXT, ended_at TEXT, cwd TEXT,
    topic TEXT, lead_{driver} TEXT, outcome TEXT, cost_usd REAL, runs INTEGER);
CREATE TABLE runs (id TEXT PRIMARY KEY, session_id TEXT, parent_id TEXT, {driver} TEXT,
    role TEXT, model TEXT, account TEXT, status TEXT, started_at TEXT, ended_at TEXT, turns INTEGER,
    input_tokens INTEGER, output_tokens INTEGER, cost_usd REAL, summary_head TEXT);
CREATE VIRTUAL TABLE memory_fts USING fts5(path, scope, kind, content,
    tokenize = 'porter unicode61');
CREATE TABLE memory_files (path TEXT PRIMARY KEY, scope TEXT, kind TEXT, mtime INTEGER,
    hash TEXT);
INSERT INTO sessions (id, started_at, runs, cost_usd) VALUES ('OLD', '2026-10-01T00:00:00.000Z', 1, 0.5);
INSERT INTO runs (id, session_id, {driver}, status, turns, cost_usd) VALUES ('R0', 'OLD', 'scribe', 'completed', 1, 0.5);
INSERT INTO memory_files VALUES ('a.md', 'user', 'memory', 1, 'h');
"
            ))
            .unwrap();
    }

    #[test]
    fn a_file_the_previous_release_wrote_is_rebuilt_and_answers_with_the_new_columns() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("index.sqlite");
        previous_release_file(&path);

        let mut idx = Index::open(&path).unwrap();
        assert!(idx.list().unwrap().is_empty());
        assert_eq!(
            idx.driver_stats("scribe", 20).unwrap(),
            DriverStats::default()
        );
        let kept: i64 = idx
            .conn
            .query_row("SELECT count(*) FROM memory_files", [], |r| r.get(0))
            .unwrap();
        assert_eq!(kept, 0, "the memory tables start empty too");
        idx.upsert(
            &session("S1", "2026-11-01T00:00:00.000Z"),
            &[run("R1", 0.5)],
        )
        .unwrap();
        assert_eq!(
            idx.show("S1").unwrap().unwrap()["runs"][0]["driver"],
            "explore"
        );
        drop(idx);

        let again = Index::open(&path).unwrap();
        assert_eq!(
            again.list().unwrap().len(),
            1,
            "a file of the current version is left alone"
        );
    }

    #[test]
    fn a_file_that_is_not_a_database_is_set_aside_and_the_index_starts_again() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("i.sqlite");
        fs::write(&path, "this was never sqlite ".repeat(300)).unwrap();
        let mut idx = Index::open(&path).unwrap();
        assert!(idx.list().unwrap().is_empty());
        idx.upsert(&session("S1", "2026-11-01T00:00:00.000Z"), &[])
            .unwrap();
        drop(idx);
        assert_eq!(Index::open(&path).unwrap().list().unwrap().len(), 1);
        assert!(
            fs::read_to_string(dir.path().join("i.sqlite.damaged"))
                .unwrap()
                .starts_with("this was never sqlite"),
            "the damaged file is kept"
        );
    }

    #[test]
    fn a_second_damaged_file_does_not_overwrite_the_first_one_set_aside() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("i.sqlite");
        for round in ["first", "second"] {
            fs::write(&path, format!("{round} {}", "not sqlite ".repeat(300))).unwrap();
            drop(Index::open(&path).unwrap());
        }
        let kept = |name: &str| fs::read_to_string(dir.path().join(name)).unwrap();
        assert!(kept("i.sqlite.damaged").starts_with("first "));
        assert!(kept("i.sqlite.damaged.1").starts_with("second "));
    }
}
