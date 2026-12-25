use busfactory_depot_core::config::{DepotConfig, Image, PassengerSpec};
use busfactory_depot_core::request::{branch_key, is_name};
use serde_json::json;

const DIGEST: &str = "0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef";

fn config(profile_extra: serde_json::Value) -> DepotConfig {
    let mut config = DepotConfig::default();
    config.images.insert(
        "rust".into(),
        Image {
            reference: format!("registry.local/depot-rust@sha256:{DIGEST}"),
            platform: Default::default(),
            toolchains: Vec::new(),
        },
    );
    let mut profile = json!({
        "cpu": "1",
        "memory": "1GiB",
        "execution_timeout_seconds": 600,
        "image": "rust",
    });
    profile
        .as_object_mut()
        .unwrap()
        .extend(profile_extra.as_object().unwrap().clone());
    config
        .profiles
        .insert("ci".into(), serde_json::from_value(profile).unwrap());
    config
}

fn spec(extra: impl FnOnce(&mut PassengerSpec)) -> PassengerSpec {
    let mut spec = PassengerSpec {
        argv: vec!["cargo".into(), "test".into()],
        profile: Some("ci".into()),
        ..PassengerSpec::default()
    };
    extra(&mut spec);
    spec
}

#[test]
fn a_branch_key_is_a_plain_name_that_keeps_branches_and_repositories_apart_697() {
    let key = branch_key("git@github.com:spdrman/busfactory.git", "Feature/X_1");
    assert!(is_name(&key), "{key}");
    assert!(key.contains("feature-x_1"), "{key}");
    assert_eq!(
        key,
        branch_key("git@github.com:spdrman/busfactory.git", "Feature/X_1")
    );
    assert_ne!(
        key,
        branch_key("git@github.com:spdrman/busfactory.git", "feature/x-1")
    );
    assert_ne!(
        key,
        branch_key("git@github.com:other/busfactory.git", "Feature/X_1")
    );
    for branch in ["", "///", &"a".repeat(300), "\u{e9}\u{e9}"] {
        assert!(is_name(&branch_key("repo", branch)), "{branch:?}");
    }
}

#[test]
fn a_profile_that_asks_for_the_branch_keys_the_passenger_by_it_697() {
    let key = branch_key("repo", "feature/x");
    let request = config(json!({"cache_key": "branch"}))
        .request(spec(|s| s.branch = Some(key.clone())))
        .unwrap();
    assert_eq!(request.cache_key, Some(key));
}

#[test]
fn a_flag_or_a_pull_request_beats_the_profile_and_no_branch_means_no_key_697() {
    let config = config(json!({"cache_key": "branch"}));
    let request = config
        .request(spec(|s| {
            s.branch = Some(branch_key("repo", "x"));
            s.cache_key = Some("mine".into());
        }))
        .unwrap();
    assert_eq!(request.cache_key.as_deref(), Some("mine"));
    let request = config
        .request(spec(|s| {
            s.branch = Some(branch_key("repo", "x"));
            s.pr = Some(7);
            s.repo = Some("acme/widgets".into());
        }))
        .unwrap();
    assert_eq!(
        request.cache_key,
        Some(busfactory_depot_core::request::pr_key("acme/widgets", 7))
    );
    assert_eq!(config.request(spec(|_| {})).unwrap().cache_key, None);
}

#[test]
fn a_profile_without_the_option_ignores_the_branch_697() {
    let request = config(json!({}))
        .request(spec(|s| s.branch = Some(branch_key("repo", "x"))))
        .unwrap();
    assert_eq!(request.cache_key, None);
}

#[test]
fn only_the_word_branch_is_a_valid_profile_cache_key_697() {
    config(json!({"cache_key": "branch"})).validate().unwrap();
    for bad in ["Branch", "main", ""] {
        let error = config(json!({"cache_key": bad})).validate().unwrap_err();
        assert!(error.to_string().contains("cache_key"), "{bad:?}: {error}");
    }
}
