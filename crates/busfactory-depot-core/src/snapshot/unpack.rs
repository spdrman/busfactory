//! Verifying and extracting an archive. The manifest is the only authority: the archive has to hold
//! exactly its entries, in its order, and nothing in the archive chooses where anything is written.

use std::fs::{self, File};
use std::io::{self, BufReader, Read, Write};
use std::path::Path;

use sha2::{Digest, Sha256};

use super::{invalid, EntryKind, SnapshotLimits, LuggageManifest, MAX_PATH_BYTES};
use crate::error::{DepotError, ErrorCode};

/// The largest window a decoder may be asked to hold (8 MiB; `pack` uses far less).
const WINDOW_LOG_MAX: u32 = 23;

/// Checks `manifest` against `digest` and the limits, then reads the tar.zst at `archive` and checks
/// every size and hash. With `dest`, which must not exist yet, the tree is written there; on any
/// failure `dest` is removed again. Without it this only verifies, as a store does before keeping
/// an upload. Memory use does not grow with the size of the snapshot's files.
pub fn unpack(
    archive: &Path,
    manifest: &LuggageManifest,
    digest: &str,
    dest: Option<&Path>,
    limits: &SnapshotLimits,
) -> Result<(), DepotError> {
    if manifest.digest() != digest {
        return Err(invalid(
            "the manifest does not have the digest it was sent under",
        ));
    }
    manifest.check(limits)?;
    if let Some(dest) = dest {
        fs::create_dir(dest).map_err(|e| {
            DepotError::new(
                ErrorCode::InvalidArgument,
                format!("cannot create {}: {e}", dest.display()),
            )
        })?;
    }
    let result = entries(archive, manifest, dest);
    if let (Err(_), Some(dest)) = (&result, dest) {
        // Ours: `create_dir` above made it. This does not follow links.
        let _ = fs::remove_dir_all(dest);
    }
    result
}

fn corrupt(error: io::Error) -> DepotError {
    invalid(format!("the archive cannot be read: {error}"))
}

fn written(path: &str, error: io::Error) -> DepotError {
    DepotError::new(ErrorCode::Internal, format!("writing {path:?}: {error}"))
}

fn entries(
    archive: &Path,
    manifest: &LuggageManifest,
    dest: Option<&Path>,
) -> Result<(), DepotError> {
    let file = File::open(archive).map_err(corrupt)?;
    let mut decoder = zstd::Decoder::with_buffer(BufReader::new(file)).map_err(corrupt)?;
    decoder.window_log_max(WINDOW_LOG_MAX).map_err(corrupt)?;
    let mut tar = tar::Archive::new(decoder);
    // Raw, so the extension records are ours to bound: the library would read a long name of any
    // size into memory.
    let mut records = tar.entries().map_err(corrupt)?.raw(true);
    let mut long_name = None;
    let mut expected = manifest.entries.iter();
    let mut buffer = vec![0u8; 64 * 1024];

    for record in &mut records {
        let mut record = record.map_err(corrupt)?;
        let kind = record.header().entry_type();
        if kind.is_gnu_longname() || kind.is_gnu_longlink() {
            if record.size() > MAX_PATH_BYTES as u64 + 1 {
                return Err(invalid("a name in the archive is too long"));
            }
            let mut name = Vec::new();
            record.read_to_end(&mut name).map_err(corrupt)?;
            if kind.is_gnu_longname() {
                name.pop_if(|b| *b == 0);
                long_name = Some(name);
            }
            continue;
        }
        let name = long_name
            .take()
            .unwrap_or_else(|| record.path_bytes().into_owned());
        let shown = String::from_utf8_lossy(&name).into_owned();
        let entry = expected
            .next()
            .filter(|entry| entry.path.as_bytes() == name)
            .ok_or_else(|| {
                invalid(format!(
                    "the archive holds {shown:?} where the manifest does not"
                ))
            })?;
        match &entry.kind {
            // Made last, below, so that no file is ever written through a link.
            EntryKind::Symlink { .. } if kind.is_symlink() && record.size() == 0 => {}
            EntryKind::File {
                size,
                sha256,
                executable,
            } if kind.is_file() && record.size() == *size => {
                let mut out = match dest {
                    Some(dest) => Some(
                        create(dest, &entry.path, *executable)
                            .map_err(|e| written(&entry.path, e))?,
                    ),
                    None => None,
                };
                let mut hash = Sha256::new();
                let mut total = 0u64;
                loop {
                    let n = record.read(&mut buffer).map_err(corrupt)?;
                    if n == 0 {
                        break;
                    }
                    hash.update(&buffer[..n]);
                    total += n as u64;
                    if let Some(out) = &mut out {
                        out.write_all(&buffer[..n])
                            .map_err(|e| written(&entry.path, e))?;
                    }
                }
                let actual: String = hash.finalize().iter().map(|b| format!("{b:02x}")).collect();
                if total != *size || actual != *sha256 {
                    return Err(invalid(format!("{shown:?} does not match its hash")));
                }
            }
            _ => {
                return Err(invalid(format!(
                    "{shown:?} in the archive is not the kind or size the manifest says"
                )))
            }
        }
    }
    if let Some(missing) = expected.next() {
        return Err(invalid(format!(
            "the archive ends before {:?}",
            missing.path
        )));
    }
    if let Some(dest) = dest {
        for entry in &manifest.entries {
            if let EntryKind::Symlink { target } = &entry.kind {
                link(dest, &entry.path, target).map_err(|e| written(&entry.path, e))?;
            }
        }
    }
    Ok(())
}

fn create(dest: &Path, path: &str, executable: bool) -> io::Result<File> {
    let full = dest.join(path);
    if let Some(parent) = full.parent() {
        fs::create_dir_all(parent)?;
    }
    let mut options = File::options();
    options.write(true).create_new(true);
    let file = options.open(full)?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        file.set_permissions(fs::Permissions::from_mode(if executable {
            0o755
        } else {
            0o644
        }))?;
    }
    #[cfg(not(unix))]
    let _ = executable;
    Ok(file)
}

fn link(dest: &Path, path: &str, target: &str) -> io::Result<()> {
    let full = dest.join(path);
    if let Some(parent) = full.parent() {
        fs::create_dir_all(parent)?;
    }
    #[cfg(unix)]
    return std::os::unix::fs::symlink(target, full);
    #[cfg(not(unix))]
    Err(io::Error::new(
        io::ErrorKind::Unsupported,
        format!("symlinks (here to {target:?}) are only extracted on unix"),
    ))
}
