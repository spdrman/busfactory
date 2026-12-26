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
    hasher.update((files as u64).to_le_bytes());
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
    let kind: u8 = match (std::fs::symlink_metadata(path), std::fs::metadata(path)) {
        (_, Err(_)) if depth > 0 => 0,
        (Ok(own), _) if own.file_type().is_symlink() => 2,
        _ => 1,
    };
    let relative = path.strip_prefix(root).unwrap_or(path);
    let name = relative.to_string_lossy();
    if kind == 0 {
        hasher.update([0u8]);
        hasher.update((name.len() as u64).to_le_bytes());
        hasher.update(name.as_bytes());
        return Ok(());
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
    let content = std::fs::read(path).map_err(|e| format!("{}: {e}", path.display()))?;
    hasher.update([kind]);
    hasher.update((name.len() as u64).to_le_bytes());
    hasher.update(name.as_bytes());
    hasher.update((content.len() as u64).to_le_bytes());
    hasher.update(content);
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
    fn bytes_that_shift_between_two_names_do_not_keep_the_digest_818e() {
        let one = busfactory_testkit::xdg_temp();
        std::fs::write(one.path().join("a.md"), "X\0b.md\0Y").unwrap();
        let two = busfactory_testkit::xdg_temp();
        std::fs::write(two.path().join("a.md"), "X").unwrap();
        std::fs::write(two.path().join("b.md"), "Y").unwrap();
        assert_ne!(of(one.path()).unwrap().1, of(two.path()).unwrap().1);
    }

    #[test]
    fn a_link_and_a_dangling_link_are_not_the_file_they_stand_for_818e() {
        let plain = busfactory_testkit::xdg_temp();
        std::fs::write(plain.path().join("a"), "same").unwrap();
        let linked = busfactory_testkit::xdg_temp();
        std::fs::write(linked.path().join("real"), "same").unwrap();
        std::os::unix::fs::symlink(linked.path().join("real"), linked.path().join("a")).unwrap();
        std::fs::remove_file(linked.path().join("real")).unwrap();
        std::fs::write(linked.path().join("real"), "same").unwrap();
        let dangling = busfactory_testkit::xdg_temp();
        std::os::unix::fs::symlink("/nonexistent-818e", dangling.path().join("a")).unwrap();
        let empty = busfactory_testkit::xdg_temp();
        let digests = [plain, linked, dangling, empty].map(|d| of(d.path()).unwrap().1);
        for i in 0..digests.len() {
            for j in i + 1..digests.len() {
                assert_ne!(digests[i], digests[j], "{i} and {j}");
            }
        }
    }

    #[test]
    fn a_missing_path_has_no_digest() {
        assert!(of(Path::new("/nonexistent-818d")).is_err());
    }
}
