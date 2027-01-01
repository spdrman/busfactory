//! Private files: everything busfactory writes under a session is readable by its owner only
//! (07 section 1). Directories get `0700`, files `0600`; other platforms get the defaults.

use std::cmp::Ordering;
use std::fs;
use std::io::{self, Write};
use std::path::{Path, PathBuf};

pub fn version_refusal(path: &Path, found: u64, current: u64) -> Option<String> {
    match found.cmp(&current) {
        Ordering::Equal => None,
        Ordering::Less => Some(format!(
            "{} was written by an older release and can't be continued",
            path.display()
        )),
        Ordering::Greater => Some(format!(
            "{} was written by a newer release, this one reads up to version {current}",
            path.display()
        )),
    }
}

pub fn free_bytes(path: &Path) -> Option<u64> {
    #[cfg(unix)]
    {
        let existing = path.ancestors().find(|p| p.exists())?;
        let stat = rustix::fs::statvfs(existing).ok()?;
        Some(stat.f_bavail.saturating_mul(stat.f_frsize))
    }
    #[cfg(not(unix))]
    {
        let _ = path;
        None
    }
}

pub fn human_bytes(bytes: u64) -> String {
    const UNITS: [&str; 5] = ["B", "KiB", "MiB", "GiB", "TiB"];
    let mut value = bytes as f64;
    let mut unit = 0;
    while value >= 1024.0 && unit < UNITS.len() - 1 {
        value /= 1024.0;
        unit += 1;
    }
    match unit {
        0 => format!("{bytes} B"),
        _ => format!("{value:.1} {}", UNITS[unit]),
    }
}

pub fn no_space_left(folder: &Path, free: Option<u64>) -> String {
    match free {
        Some(free) => format!(
            "no space left on the disk holding {} ({} free)",
            folder.display(),
            human_bytes(free)
        ),
        None => format!("no space left on the disk holding {}", folder.display()),
    }
}

pub fn describe(path: &Path, e: &io::Error, free: Option<u64>) -> String {
    let enospc = cfg!(unix) && e.raw_os_error() == Some(28);
    if enospc || e.kind() == io::ErrorKind::StorageFull {
        return no_space_left(path.parent().unwrap_or(path), free);
    }
    format!("{}: {e}", path.display())
}

pub fn with_path(path: &Path, e: io::Error) -> io::Error {
    let said = describe(path, &e, free_bytes(path));
    io::Error::new(e.kind(), said)
}

pub fn create_private_dir(path: &Path) -> io::Result<()> {
    #[cfg(unix)]
    let made = {
        use std::os::unix::fs::DirBuilderExt;
        fs::DirBuilder::new()
            .recursive(true)
            .mode(0o700)
            .create(path)
    };
    #[cfg(not(unix))]
    let made = fs::create_dir_all(path);
    made.map_err(|e| with_path(path, e))
}

pub fn write_private(path: impl AsRef<Path>, data: impl AsRef<[u8]>) -> io::Result<()> {
    let path = path.as_ref();
    let written = (|| {
        let mut opts = fs::OpenOptions::new();
        opts.write(true).create(true).truncate(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            opts.mode(0o600);
        }
        let mut file = opts.open(path)?;
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            file.set_permissions(fs::Permissions::from_mode(0o600))?;
        }
        file.write_all(data.as_ref())
    })();
    written.map_err(|e| with_path(path, e))
}

/// Why `read_regular` read nothing.
#[derive(Debug, thiserror::Error)]
pub enum ReadError {
    #[error("not a regular file")]
    NotRegular,
    #[error("{0} bytes, the most is {1}")]
    TooBig(u64, u64),
    #[error(transparent)]
    Io(#[from] io::Error),
}

/// Reads `path` if it is a regular file of at most `cap` bytes. The file is opened with
/// `O_NONBLOCK`, so a fifo answers at once instead of hanging the caller, and the type and size
/// are taken from the open file (`fstat`), so a swap between a check and the open changes
/// nothing. A symlink is followed to what it names, which then has to pass the same checks.
pub fn read_regular(path: &Path, cap: u64) -> Result<Vec<u8>, ReadError> {
    use std::io::Read;
    let mut opts = fs::OpenOptions::new();
    opts.read(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        opts.custom_flags(rustix::fs::OFlags::NONBLOCK.bits() as i32);
    }
    let file = opts.open(path)?;
    let md = file.metadata()?;
    if !md.is_file() {
        return Err(ReadError::NotRegular);
    }
    if md.len() > cap {
        return Err(ReadError::TooBig(md.len(), cap));
    }
    let mut bytes = Vec::new();
    file.take(cap + 1).read_to_end(&mut bytes)?;
    if bytes.len() as u64 > cap {
        return Err(ReadError::TooBig(bytes.len() as u64, cap));
    }
    Ok(bytes)
}

/// Writes `data` to a new temp file next to `path` and syncs it; `commit_staged` renames it into
/// place. The temp name is random and the file is created with `O_CREAT|O_EXCL` (which never
/// follows a symlink) and mode `0600`, so nothing planted in the directory can redirect the write.
/// On an error nothing is left behind: a temp file this call did not create is never removed.
pub fn stage_private(path: &Path, data: impl AsRef<[u8]>) -> io::Result<PathBuf> {
    let name = path
        .file_name()
        .ok_or_else(|| io::Error::other("no file name"))?
        .to_string_lossy();
    let tmp = path.with_file_name(format!(".{name}.{}.tmp", ulid::Ulid::new()));
    let mut opts = fs::OpenOptions::new();
    opts.write(true).create_new(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        opts.mode(0o600);
    }
    let mut file = opts.open(&tmp)?;
    if let Err(e) = file.write_all(data.as_ref()).and_then(|()| file.sync_all()) {
        let _ = fs::remove_file(&tmp);
        return Err(e);
    }
    Ok(tmp)
}

/// Renames a file `stage_private` made over `path` (a rename never follows a symlink at `path`, it
/// replaces it), then checks that `path` is a plain file and syncs the directory (best effort).
pub fn commit_staged(tmp: &Path, path: &Path) -> io::Result<()> {
    if let Err(e) = fs::rename(tmp, path) {
        let _ = fs::remove_file(tmp);
        return Err(e);
    }
    let md = fs::symlink_metadata(path)?;
    if md.file_type().is_symlink() || !md.is_file() {
        return Err(io::Error::other(format!(
            "{} is not a plain file after the write",
            path.display()
        )));
    }
    if let Some(dir) = path.parent().filter(|d| !d.as_os_str().is_empty()) {
        if let Ok(d) = fs::File::open(dir) {
            let _ = d.sync_all();
        }
    }
    Ok(())
}

/// Writes `data` next to `path`, syncs it, and renames it over `path`, so a reader (or a crash)
/// sees the old file or the new one and never half of either. Mode `0600`, through
/// `stage_private`, so a symlink planted where a temp file might go is never written through.
pub fn write_atomic(path: &Path, data: impl AsRef<[u8]>) -> io::Result<()> {
    let tmp = stage_private(path, data)?;
    commit_staged(&tmp, path)
}

/// Replaces `path` while holding an exclusive `fs4` lock on it, for the files two busfactory
/// processes may write at once (logbooks, transfers; 07 section 5). The lock is held for this one
/// write.
pub fn write_locked(path: &Path, data: impl AsRef<[u8]>) -> io::Result<()> {
    use fs4::fs_std::FileExt;
    let mut file = open_private(path, false)?;
    file.lock_exclusive()?;
    let done = (|| {
        file.set_len(0)?;
        file.write_all(data.as_ref())?;
        file.sync_all()
    })();
    FileExt::unlock(&file)?;
    done
}

/// Reads `path` while holding a shared lock, so a writer in another process is never seen
/// half way through its write. `None` for a file that does not exist.
pub fn read_locked(path: &Path) -> io::Result<Option<String>> {
    use fs4::fs_std::FileExt;
    use std::io::Read;
    let mut file = match fs::File::open(path) {
        Ok(f) => f,
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(None),
        Err(e) => return Err(e),
    };
    FileExt::lock_shared(&file)?;
    let mut text = String::new();
    let done = file.read_to_string(&mut text);
    FileExt::unlock(&file)?;
    done.map(|_| Some(text))
}

/// Read, change and write back under one exclusive lock, for the files two processes may
/// change at once (a logbook section, `LEARNINGS.md`). `change` gets the current text (empty for
/// a file that did not exist) and returns the new one; its error leaves the file alone.
pub fn update_locked(
    path: &Path,
    change: impl FnOnce(&str) -> io::Result<String>,
) -> io::Result<()> {
    use fs4::fs_std::FileExt;
    use std::io::{Read, Seek, SeekFrom};
    let mut opts = fs::OpenOptions::new();
    opts.read(true).write(true).create(true).truncate(false);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        opts.mode(0o600);
    }
    let mut file = opts.open(path)?;
    FileExt::lock_exclusive(&file)?;
    let done = (|| {
        let mut old = String::new();
        file.read_to_string(&mut old)?;
        let new = change(&old)?;
        file.set_len(0)?;
        file.seek(SeekFrom::Start(0))?;
        file.write_all(new.as_bytes())?;
        file.sync_all()
    })();
    FileExt::unlock(&file)?;
    done
}

/// FNV-1a over `bytes` as 16 hex digits. Stable across Rust versions and platforms, which
/// `DefaultHasher` is not, so a hash stored in `index.sqlite` still means something next year.
pub fn content_hash(bytes: &[u8]) -> String {
    let mut h: u64 = 0xcbf2_9ce4_8422_2325;
    for b in bytes {
        h ^= u64::from(*b);
        h = h.wrapping_mul(0x0000_0100_0000_01b3);
    }
    format!("{h:016x}")
}

fn open_private(path: &Path, truncate: bool) -> io::Result<fs::File> {
    let mut opts = fs::OpenOptions::new();
    opts.write(true).create(true).truncate(truncate);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        opts.mode(0o600);
    }
    opts.open(path)
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;
    use std::os::unix::fs::PermissionsExt;

    fn mode(p: &Path) -> u32 {
        fs::metadata(p).unwrap().permissions().mode() & 0o777
    }

    #[test]
    fn a_failed_private_write_names_the_path_915() {
        let tmp = tempfile::tempdir().unwrap();
        let file = tmp.path().join("no/such/dir/session.json");
        let e = write_private(&file, "{}").unwrap_err();
        assert!(e.to_string().contains(file.to_str().unwrap()), "{e}");
    }

    #[test]
    fn a_failed_private_dir_names_the_path_915() {
        let tmp = tempfile::tempdir().unwrap();
        let blocker = tmp.path().join("blocker");
        fs::write(&blocker, "").unwrap();
        let dir = blocker.join("sessions");
        let e = create_private_dir(&dir).unwrap_err();
        assert!(e.to_string().contains(dir.to_str().unwrap()), "{e}");
    }

    #[test]
    fn no_space_left_names_the_folder_and_the_free_space_915() {
        let e = io::Error::from_raw_os_error(28);
        let said = describe(
            Path::new("/data/busfactory/sessions/x/session.json"),
            &e,
            Some(642 << 20),
        );
        assert!(
            said.contains("no space left on the disk holding /data/busfactory/sessions/x"),
            "{said}"
        );
        assert!(said.contains("642.0 MiB free"), "{said}");
        assert!(!said.contains("os error"), "{said}");
    }

    #[test]
    fn other_errors_keep_their_cause_and_gain_the_path_915() {
        let e = io::Error::from(io::ErrorKind::PermissionDenied);
        let said = describe(Path::new("/data/a.json"), &e, Some(1 << 40));
        assert!(said.starts_with("/data/a.json: "), "{said}");
    }

    #[test]
    fn free_bytes_reads_the_volume_under_a_folder_that_does_not_exist_yet_915() {
        let tmp = tempfile::tempdir().unwrap();
        let free = free_bytes(&tmp.path().join("not/yet/here"));
        assert!(free.is_some_and(|f| f > 0), "{free:?}");
    }

    #[test]
    fn dirs_are_0700_at_every_level_and_files_0600() {
        let tmp = tempfile::tempdir().unwrap();
        let deep = tmp.path().join("a/b/c");
        create_private_dir(&deep).unwrap();
        for d in ["a", "a/b", "a/b/c"] {
            assert_eq!(mode(&tmp.path().join(d)), 0o700, "{d}");
        }
        let f = deep.join("session.json");
        write_private(&f, "{}").unwrap();
        assert_eq!(mode(&f), 0o600);
    }

    #[test]
    fn an_atomic_write_replaces_the_file_and_leaves_no_temp_behind() {
        let tmp = tempfile::tempdir().unwrap();
        let f = tmp.path().join("session.json");
        write_atomic(&f, "one").unwrap();
        write_atomic(&f, "two").unwrap();
        assert_eq!(fs::read_to_string(&f).unwrap(), "two");
        assert_eq!(mode(&f), 0o600);
        let names: Vec<_> = fs::read_dir(tmp.path()).unwrap().collect();
        assert_eq!(names.len(), 1);
    }

    #[test]
    fn locked_writers_in_two_threads_never_interleave() {
        let tmp = tempfile::tempdir().unwrap();
        let f = tmp.path().join("logbook.md");
        let writers: Vec<_> = ["a", "b"]
            .map(|c| {
                let f = f.clone();
                std::thread::spawn(move || {
                    for _ in 0..50 {
                        write_locked(&f, c.repeat(4096)).unwrap();
                    }
                })
            })
            .into();
        for w in writers {
            w.join().unwrap();
        }
        let text = fs::read_to_string(&f).unwrap();
        assert_eq!(text.len(), 4096);
        assert!(text.chars().all(|c| c == text.chars().next().unwrap()));
        assert_eq!(mode(&f), 0o600);
    }

    #[test]
    fn a_wider_existing_file_is_narrowed() {
        let tmp = tempfile::tempdir().unwrap();
        let f = tmp.path().join("x");
        fs::write(&f, "old contents").unwrap();
        fs::set_permissions(&f, fs::Permissions::from_mode(0o644)).unwrap();
        write_private(&f, "new").unwrap();
        assert_eq!(mode(&f), 0o600);
        assert_eq!(fs::read_to_string(&f).unwrap(), "new");
    }
}
