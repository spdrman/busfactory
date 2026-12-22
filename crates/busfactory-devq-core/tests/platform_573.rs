use busfactory_devq_core::config::{DevqConfig, Image, JobSpec};
use busfactory_devq_core::{Arch, Platform};

const DIGEST: &str = "0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef";

fn image(arch: Arch) -> Image {
    Image {
        reference: format!("registry.local/devq-rust@sha256:{DIGEST}"),
        platform: Platform { arch },
    }
}

fn config(aliases: &[(&str, Arch)]) -> DevqConfig {
    let mut config = DevqConfig::default();
    for (alias, arch) in aliases {
        config.images.insert((*alias).into(), image(*arch));
    }
    config
}

fn spec(image: &str) -> JobSpec {
    JobSpec {
        argv: vec!["cargo".into(), "test".into()],
        profile: Some("unit-test".into()),
        image: Some(image.into()),
        ..JobSpec::default()
    }
}

#[test]
fn the_platform_of_a_job_comes_from_the_image_alias_when_nothing_else_says() {
    let c = config(&[("rust", Arch::Amd64), ("rust-arm64", Arch::Arm64)]);
    assert_eq!(
        c.request(spec("rust-arm64")).unwrap().platform.arch,
        Arch::Arm64
    );
    assert_eq!(c.request(spec("rust")).unwrap().platform.arch, Arch::Amd64);
    assert_eq!(
        c.request(spec("unknown-here")).unwrap().platform.arch,
        Arch::Amd64
    );
}

#[test]
fn an_alias_named_by_the_profile_decides_too() {
    let mut c = config(&[("rust-arm64", Arch::Arm64)]);
    c.profiles.insert(
        "unit-test-arm64".into(),
        busfactory_devq_core::config::Profile {
            cpu: "2".into(),
            memory: "4GiB".into(),
            execution_timeout_seconds: 1800,
            image: Some("rust-arm64".into()),
        },
    );
    let s = JobSpec {
        image: None,
        profile: Some("unit-test-arm64".into()),
        ..spec("x")
    };
    assert_eq!(c.request(s).unwrap().platform.arch, Arch::Arm64);
}

#[test]
fn a_platform_that_is_asked_for_beats_the_alias_and_the_pool_then_says_no() {
    let c = config(&[("rust", Arch::Amd64)]);
    let s = JobSpec {
        platform: Some(Platform { arch: Arch::Arm64 }),
        ..spec("rust")
    };
    let request = c.request(s).unwrap();
    assert_eq!(request.platform.arch, Arch::Arm64);
    assert!(c.admit(&request).is_err());
}

#[test]
fn a_refusal_for_the_wrong_platform_says_which_flag_fixes_it() {
    let c = config(&[("rust-arm64", Arch::Arm64)]);
    let s = JobSpec {
        platform: Some(Platform { arch: Arch::Amd64 }),
        ..spec("rust-arm64")
    };
    let request = c.request(s).unwrap();
    let message = c.admit(&request).unwrap_err().message;
    assert!(message.contains("--platform arm64"), "{message}");
}

#[test]
fn fan_out_makes_one_request_per_architecture_the_alias_family_covers() {
    let c = config(&[("rust", Arch::Amd64), ("rust-arm64", Arch::Arm64)]);
    let requests = c.fan_out(spec("rust")).unwrap();
    let seen: Vec<(&str, Arch)> = requests
        .iter()
        .map(|r| (r.image.as_str(), r.platform.arch))
        .collect();
    assert_eq!(seen, [("rust", Arch::Amd64), ("rust-arm64", Arch::Arm64)]);
    assert_ne!(requests[0].idempotency_key, requests[1].idempotency_key);

    let suffixed = config(&[("rust-amd64", Arch::Amd64), ("rust-arm64", Arch::Arm64)]);
    let seen: Vec<&str> = suffixed
        .fan_out(spec("rust"))
        .unwrap()
        .iter()
        .map(|r| r.image.clone())
        .collect::<Vec<_>>()
        .iter()
        .map(|s| s.as_str())
        .map(|s| if s == "rust-amd64" { "a" } else { "b" })
        .collect();
    assert_eq!(seen, ["a", "b"]);
}

#[test]
fn a_key_that_was_given_is_kept_apart_per_architecture_so_a_retry_finds_both_jobs() {
    let c = config(&[("rust", Arch::Amd64), ("rust-arm64", Arch::Arm64)]);
    let s = JobSpec {
        idempotency_key: Some("k1".into()),
        ..spec("rust")
    };
    let keys: Vec<String> = c
        .fan_out(s)
        .unwrap()
        .into_iter()
        .map(|r| r.idempotency_key)
        .collect();
    assert_eq!(keys, ["k1-amd64", "k1-arm64"]);
}

#[test]
fn with_one_architecture_known_or_none_there_is_one_plain_request() {
    let only = config(&[("rust", Arch::Amd64)]);
    assert_eq!(only.fan_out(spec("rust")).unwrap().len(), 1);
    let none = config(&[]);
    let one = none.fan_out(spec("rust")).unwrap();
    assert_eq!(one.len(), 1);
    assert_eq!(one[0].image, "rust");
}
