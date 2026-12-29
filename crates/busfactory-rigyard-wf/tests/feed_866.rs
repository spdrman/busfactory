use busfactory_rigyard_wf::install::{FEED_PATCH, PATCH};
use sha2::{Digest, Sha256};

const FEED_PATCH_SHA256: &str = "f06bfca362ef9121114f5be252d8bf01f07fc0e3203224fed79db2d254f1251a";

#[test]
fn the_installer_carries_the_viewer_feed_patch_beside_the_admission_patch_866() {
    let sha = format!("{:x}", Sha256::digest(FEED_PATCH.as_bytes()));
    assert_eq!(sha, FEED_PATCH_SHA256);
    assert!(FEED_PATCH.contains("crates/wave-factory/src/machine/state.rs"));
    assert!(!PATCH.contains("rigyard_waiting"));
    assert!(FEED_PATCH.contains("rigyard_waiting"));
}

#[test]
fn the_viewer_feed_reads_the_one_state_folder_of_rigyard_866() {
    assert!(FEED_PATCH.contains("home.join(\"rigyard/holders\")"));
    assert!(!FEED_PATCH.contains("rigyard/wf"));
    assert!(!FEED_PATCH
        .lines()
        .any(|l| l.starts_with('+') && l.trim_start_matches('+').trim_start().starts_with("//")));
}
