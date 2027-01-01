use busfactory_depot_core::request::{git_repo_of, is_git_repo, repo_from_remote};
use std::process::Command;

#[test]
fn a_remote_gives_owner_and_name_without_credentials_or_host_1023() {
    for url in [
        "https://github.com/spdrman/busfactory.git",
        "https://x-access-token:s3cret@github.com/spdrman/busfactory",
        "ssh://git@github.com:22/spdrman/busfactory.git",
        "git@github.com:spdrman/busfactory.git",
        "https://github.com/spdrman/busfactory.git/",
    ] {
        assert_eq!(
            repo_from_remote(url).as_deref(),
            Some("spdrman/busfactory"),
            "{url}"
        );
    }
}

#[test]
fn a_remote_without_an_owner_or_with_a_space_gives_none_1023() {
    for url in [
        "",
        "/srv/git/widgets.git",
        "https://github.com",
        "https://github.com/widgets",
        "https://github.com/a b/c",
    ] {
        assert_eq!(repo_from_remote(url), None, "{url}");
    }
}

#[test]
fn a_repo_name_is_owner_slash_name_or_one_folder_name_1023() {
    for good in ["spdrman/busfactory", "widgets", "my.repo_2"] {
        assert!(is_git_repo(good), "{good}");
    }
    for bad in [
        "",
        "a/b/c",
        "a b",
        "https://x",
        ".hidden",
        "a/.b",
        "a/",
        "/a",
        "a\\b",
    ] {
        assert!(!is_git_repo(bad), "{bad:?}");
    }
}

#[test]
fn a_workspace_uses_its_origin_and_falls_back_to_its_folder_1023() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().join("widgets");
    std::fs::create_dir(&root).unwrap();
    assert_eq!(git_repo_of(&root).as_deref(), Some("widgets"));
    for args in [
        &["init", "-q"][..],
        &[
            "remote",
            "add",
            "origin",
            "https://x-access-token:s3cret@github.com/spdrman/widgets.git",
        ][..],
    ] {
        assert!(Command::new("git")
            .args(args)
            .current_dir(&root)
            .status()
            .unwrap()
            .success());
    }
    assert_eq!(git_repo_of(&root).as_deref(), Some("spdrman/widgets"));
}
