//! #415: whoever sends an archive, extraction writes only what a safe manifest names, with the
//! content it names, under the destination.

use std::fs;
use std::path::{Path, PathBuf};

use busfactory_devq_core::snapshot::{
    unpack, EntryKind, ManifestEntry, SnapshotLimits, SnapshotManifest,
};
use busfactory_devq_core::{DevqError, ErrorCode};
use sha2::{Digest, Sha256};
use tar::EntryType;
use tempfile::TempDir;

fn file(path: &str, content: &[u8]) -> ManifestEntry {
    ManifestEntry {
        path: path.into(),
        kind: EntryKind::File {
            size: content.len() as u64,
            sha256: Sha256::digest(content)
                .iter()
                .map(|b| format!("{b:02x}"))
                .collect(),
            executable: false,
        },
    }
}

fn link(path: &str, target: &str) -> ManifestEntry {
    ManifestEntry {
        path: path.into(),
        kind: EntryKind::Symlink {
            target: target.into(),
        },
    }
}

/// A hostile archive: names are written into the header as given, without the library's checks.
fn archive(dir: &Path, records: &[(EntryType, &str, &[u8])]) -> PathBuf {
    let path = dir.join("hostile.tar.zst");
    let encoder = zstd::Encoder::new(fs::File::create(&path).unwrap(), 3).unwrap();
    let mut tar = tar::Builder::new(encoder);
    for (kind, name, data) in records {
        let mut header = tar::Header::new_gnu();
        header.set_entry_type(*kind);
        header.as_old_mut().name[..name.len()].copy_from_slice(name.as_bytes());
        header.set_size(data.len() as u64);
        header.set_mode(0o644);
        header.set_cksum();
        tar.append(&header, *data).unwrap();
    }
    tar.into_inner().unwrap().finish().unwrap();
    path
}

/// Extracts into `<tmp>/dest` and expects a refusal that leaves no `dest` behind.
fn refused(
    tmp: &TempDir,
    manifest: &SnapshotManifest,
    records: &[(EntryType, &str, &[u8])],
) -> DevqError {
    let archive = archive(tmp.path(), records);
    let dest = tmp.path().join("dest");
    let error = unpack(
        &archive,
        manifest,
        &manifest.digest(),
        Some(&dest),
        &SnapshotLimits::default(),
    )
    .expect_err("accepted");
    assert!(!dest.exists(), "{error}: left a partial tree");
    let left: Vec<_> = fs::read_dir(tmp.path())
        .unwrap()
        .map(|e| e.unwrap().file_name())
        .collect();
    assert_eq!(left, ["hostile.tar.zst"], "{error}: wrote outside dest");
    error
}

fn manifest(entries: Vec<ManifestEntry>) -> SnapshotManifest {
    SnapshotManifest::new(entries)
}

#[test]
fn a_manifest_with_an_unsafe_path_is_refused() {
    let long = "n".repeat(256);
    for path in [
        "../escape",
        "a/../../escape",
        "/etc/passwd",
        "a//b",
        "./a",
        "a/",
        "",
        "a\\b",
        "a\0b",
        ".git/hooks/pre-commit",
        "sub/.GIT/config",
        &long,
    ] {
        let tmp = tempfile::tempdir().unwrap();
        let error = refused(
            &tmp,
            &manifest(vec![file(path, b"x")]),
            &[(EntryType::Regular, "x", b"x")],
        );
        assert_eq!(error.code, ErrorCode::SnapshotInvalid, "{path:?}: {error}");
        assert!(
            error.message.contains("safe relative path"),
            "{path:?}: {error}"
        );
    }
}

#[test]
fn a_manifest_with_colliding_or_nested_names_is_refused() {
    let cases = [
        vec![file("Readme", b"a"), file("readme", b"b")],
        vec![file("Dir/a", b"a"), file("dir/b", b"b")],
        vec![file("a", b"a"), file("a/b", b"b")],
        vec![file("a", b"a"), file("a.b", b"b"), file("a/b", b"c")],
        vec![link("a", "b"), file("a/c", b"c")],
        vec![file("a", b"a"), file("a", b"a")],
    ];
    for entries in cases {
        let tmp = tempfile::tempdir().unwrap();
        let m = manifest(entries);
        let error = refused(&tmp, &m, &[]);
        assert_eq!(error.code, ErrorCode::SnapshotInvalid, "{m:?}: {error}");
        assert!(
            !error.message.contains("archive"),
            "{m:?} got as far as the archive: {error}"
        );
    }
}

#[test]
fn a_link_that_leaves_the_tree_is_refused_even_through_other_links() {
    let cases = [
        vec![link("l", "/etc")],
        vec![link("l", "..")],
        vec![link("d/l", "../..")],
        // Reads as `d`, resolves to the parent of the root.
        vec![link("d/up", ".."), link("l", "d/up/..")],
        vec![link("d/up", ".."), link("l", "D/UP/..")],
        vec![link("a", "b"), link("b", "a")],
        vec![link("l", ".git/config")],
        vec![link("l", "")],
    ];
    for entries in cases {
        let tmp = tempfile::tempdir().unwrap();
        let m = manifest(entries);
        let error = refused(&tmp, &m, &[]);
        assert!(
            error.message.contains("leaves the workspace"),
            "{m:?}: {error}"
        );
    }
    // Staying inside is fine, through another link too.
    let ok = manifest(vec![
        link("d/up", ".."),
        link("l", "d/up/d"),
        link("dangling", "d/none"),
    ]);
    ok.check(&SnapshotLimits::default()).unwrap();
}

#[test]
fn the_archive_cannot_name_anything_the_manifest_does_not() {
    let m = manifest(vec![file("a", b"x")]);
    let cases: &[&[(EntryType, &str, &[u8])]] = &[
        &[(EntryType::Regular, "../escape", b"x")],
        &[(EntryType::Regular, "b", b"x")],
        &[
            (EntryType::Regular, "a", b"x"),
            (EntryType::Regular, "b", b"x"),
        ],
        &[
            (EntryType::Regular, "a", b"x"),
            (EntryType::Regular, "a", b"x"),
        ],
        // The long name record wins over the header's name, so it is what gets compared.
        &[
            (EntryType::GNULongName, "././@LongLink", b"../escape\0"),
            (EntryType::Regular, "a", b"x"),
        ],
        &[],
    ];
    for records in cases {
        let tmp = tempfile::tempdir().unwrap();
        let error = refused(&tmp, &m, records);
        assert_eq!(error.code, ErrorCode::SnapshotInvalid, "{error}");
    }
}

#[test]
fn only_files_and_links_are_extracted() {
    let m = manifest(vec![file("a", b"")]);
    for kind in [
        EntryType::Fifo,
        EntryType::Char,
        EntryType::Block,
        EntryType::Link,
        EntryType::Symlink,
        EntryType::Directory,
        EntryType::XHeader,
        EntryType::GNUSparse,
    ] {
        let tmp = tempfile::tempdir().unwrap();
        let error = refused(&tmp, &m, &[(kind, "a", b"")]);
        assert_eq!(error.code, ErrorCode::SnapshotInvalid, "{kind:?}: {error}");
    }
}

#[test]
fn an_oversized_name_record_is_not_read_into_memory() {
    let tmp = tempfile::tempdir().unwrap();
    let huge = vec![b'a'; 1 << 20];
    let error = refused(
        &tmp,
        &manifest(vec![file("a", b"x")]),
        &[
            (EntryType::GNULongName, "././@LongLink", &huge),
            (EntryType::Regular, "a", b"x"),
        ],
    );
    assert!(error.message.contains("too long"), "{error}");
}

#[test]
fn wrong_content_is_refused() {
    let m = manifest(vec![file("a", b"good")]);
    for (data, why) in [(&b"evil"[..], "hash"), (&b"longer"[..], "size")] {
        let tmp = tempfile::tempdir().unwrap();
        let error = refused(&tmp, &m, &[(EntryType::Regular, "a", data)]);
        assert!(error.message.contains(why), "{error}");
    }
}

#[test]
fn a_truncated_or_garbled_archive_is_refused() {
    let tmp = tempfile::tempdir().unwrap();
    let content = vec![7u8; 100_000];
    let m = manifest(vec![file("a", &content)]);
    let good = archive(tmp.path(), &[(EntryType::Regular, "a", &content)]);
    unpack(&good, &m, &m.digest(), None, &SnapshotLimits::default())
        .expect("the good one verifies");

    let bytes = fs::read(&good).unwrap();
    for broken in [&bytes[..bytes.len() / 2], b"not zstd at all"] {
        fs::write(&good, broken).unwrap();
        let dest = tmp.path().join("dest");
        let error = unpack(
            &good,
            &m,
            &m.digest(),
            Some(&dest),
            &SnapshotLimits::default(),
        )
        .unwrap_err();
        assert_eq!(error.code, ErrorCode::SnapshotInvalid, "{error}");
        assert!(!dest.exists());
    }
}

#[test]
fn the_manifest_has_to_match_its_digest_and_the_quotas() {
    let tmp = tempfile::tempdir().unwrap();
    let m = manifest(vec![file("a", b"12345"), file("b", b"12345")]);
    let path = archive(
        tmp.path(),
        &[
            (EntryType::Regular, "a", b"12345"),
            (EntryType::Regular, "b", b"12345"),
        ],
    );
    let limits = SnapshotLimits::default();

    let other = manifest(vec![file("a", b"x")]).digest();
    let error = unpack(&path, &m, &other, None, &limits).unwrap_err();
    assert_eq!(error.code, ErrorCode::SnapshotInvalid);

    for limits in [
        SnapshotLimits {
            max_bytes: 9,
            ..limits
        },
        SnapshotLimits {
            max_entries: 1,
            ..limits
        },
    ] {
        let error = unpack(&path, &m, &m.digest(), None, &limits).unwrap_err();
        assert_eq!(error.code, ErrorCode::PayloadTooLarge, "{error}");
    }

    // Sizes that would overflow a sum are still over the limit.
    let mut big = m.clone();
    for entry in &mut big.entries {
        if let EntryKind::File { size, .. } = &mut entry.kind {
            *size = u64::MAX;
        }
    }
    assert_eq!(
        big.check(&limits).unwrap_err().code,
        ErrorCode::PayloadTooLarge
    );

    let mut newer = m.clone();
    newer.version += 1;
    assert_eq!(
        newer.check(&limits).unwrap_err().code,
        ErrorCode::SnapshotInvalid
    );
}

#[test]
fn an_existing_destination_is_left_alone() {
    let tmp = tempfile::tempdir().unwrap();
    let m = manifest(vec![file("a", b"x")]);
    let path = archive(tmp.path(), &[(EntryType::Regular, "a", b"x")]);
    let dest = tmp.path().join("dest");
    fs::create_dir(&dest).unwrap();
    fs::write(dest.join("mine"), "keep").unwrap();
    let error = unpack(
        &path,
        &m,
        &m.digest(),
        Some(&dest),
        &SnapshotLimits::default(),
    )
    .unwrap_err();
    assert_eq!(error.code, ErrorCode::InvalidArgument);
    assert_eq!(fs::read_to_string(dest.join("mine")).unwrap(), "keep");
}
