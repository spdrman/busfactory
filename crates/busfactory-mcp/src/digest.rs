use std::path::{Path, PathBuf};

use sha2::{Digest, Sha256};

const FILES_MAX: usize = 2000;
const BYTES_MAX: u64 = 16 * 1024 * 1024;
const DEPTH_MAX: usize = 8;

pub(crate) fn of(path: &Path) -> Result<(PathBuf, String), String> {
    let real = path
        .canonicalize()
        .map_err(|e| format!("{} does not read: {e}", path.display()))?;
    let mut hasher = Sha256::new();
    let (mut files, mut bytes) = (0usize, 0u64);
    feed(&real, &real, 0, &mut hasher, &mut files, &mut bytes)?;
    Ok((real, format!("{:x}", hasher.finalize())))
}

fn feed(
    root: &Path,
    path: &Path,
    depth: usize,
    hasher: &mut Sha256,
    files: &mut usize,
    bytes: &mut u64,
) -> Result<(), String> {
    if depth > DEPTH_MAX {
        return Err(format!(
            "{} is nested too deep to be digested",
            root.display()
        ));
    }
    let meta = std::fs::metadata(path).map_err(|e| format!("{}: {e}", path.display()))?;
    if meta.is_dir() {
        let mut entries: Vec<_> = std::fs::read_dir(path)
            .map_err(|e| format!("{}: {e}", path.display()))?
            .flatten()
            .map(|e| e.path())
            .collect();
        entries.sort();
        for entry in entries {
            feed(root, &entry, depth + 1, hasher, files, bytes)?;
        }
        return Ok(());
    }
    *files += 1;
    *bytes += meta.len();
    if *files > FILES_MAX || *bytes > BYTES_MAX {
        return Err(format!(
            "{} is too large to be digested ({FILES_MAX} files, {} MiB at most)",
            root.display(),
            BYTES_MAX / 1024 / 1024
        ));
    }
    let relative = path.strip_prefix(root).unwrap_or(path);
    hasher.update(relative.to_string_lossy().as_bytes());
    hasher.update([0]);
    hasher.update(std::fs::read(path).map_err(|e| format!("{}: {e}", path.display()))?);
    hasher.update([0]);
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_digest_follows_the_content_and_the_names_and_not_the_time() {
        let dir = busfactory_testkit::xdg_temp();
        std::fs::write(dir.path().join("a"), "one").unwrap();
        let (_, first) = of(dir.path()).unwrap();
        assert_eq!(of(dir.path()).unwrap().1, first);
        std::fs::write(dir.path().join("a"), "two").unwrap();
        assert_ne!(of(dir.path()).unwrap().1, first);
        std::fs::write(dir.path().join("a"), "one").unwrap();
        assert_eq!(of(dir.path()).unwrap().1, first);
        std::fs::rename(dir.path().join("a"), dir.path().join("b")).unwrap();
        assert_ne!(of(dir.path()).unwrap().1, first);
    }

    #[test]
    fn a_missing_path_has_no_digest() {
        assert!(of(Path::new("/nonexistent-818d")).is_err());
    }
}
