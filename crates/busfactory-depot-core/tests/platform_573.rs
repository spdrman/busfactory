use busfactory_depot_core::config::{DepotConfig, Image, PassengerSpec};
use busfactory_depot_core::{Arch, Platform};

const DIGEST: &str = "0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef";

fn image(arch: Arch) -> Image {
    Image {
        reference: format!("registry.local/depot-rust@sha256:{DIGEST}"),
        platform: Platform { arch },
        toolchains: Vec::new(),
    }
}

fn config(aliases: &[(&str, Arch)]) -> DepotConfig {
    let mut config = DepotConfig::default();
    for (alias, arch) in aliases {
        config.images.insert((*alias).into(), image(*arch));
    }
    config
}

fn spec(image: &str) -> PassengerSpec {
    PassengerSpec {
        argv: vec!["cargo".into(), "test".into()],
        profile: Some("unit-test".into()),
        image: Some(image.into()),
        ..PassengerSpec::default()
    }
}

#[test]
fn a_platform_that_is_asked_for_beats_the_alias_and_the_fleet_then_says_no() {
    let c = config(&[("rust", Arch::Amd64)]);
    let s = PassengerSpec {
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
    let s = PassengerSpec {
        platform: Some(Platform { arch: Arch::Amd64 }),
        ..spec("rust-arm64")
    };
    let request = c.request(s).unwrap();
    let message = c.admit(&request).unwrap_err().message;
    assert!(message.contains("--platform arm64"), "{message}");
}

#[test]
fn any_arch_makes_one_request_that_carries_the_image_of_each_architecture_the_family_covers() {
    let c = config(&[("rust", Arch::Amd64), ("rust-arm64", Arch::Arm64)]);
    let request = c.any_arch(spec("rust")).unwrap();
    let seen: Vec<(&str, Arch)> = request
        .alternatives
        .iter()
        .map(|a| (a.image.as_str(), a.platform.arch))
        .collect();
    assert_eq!(seen, [("rust", Arch::Amd64), ("rust-arm64", Arch::Arm64)]);
    assert_eq!(request.image, "rust");
    assert_eq!(request.platform.arch, Arch::Amd64);

    let suffixed = config(&[("rust-amd64", Arch::Amd64), ("rust-arm64", Arch::Arm64)]);
    let request = suffixed.any_arch(spec("rust")).unwrap();
    let images: Vec<&str> = request
        .alternatives
        .iter()
        .map(|a| a.image.as_str())
        .collect();
    assert_eq!(images, ["rust-amd64", "rust-arm64"]);
}

#[test]
fn a_key_that_was_given_is_kept_as_it_is_on_the_one_request() {
    let c = config(&[("rust", Arch::Amd64), ("rust-arm64", Arch::Arm64)]);
    let s = PassengerSpec {
        idempotency_key: Some("k1".into()),
        ..spec("rust")
    };
    assert_eq!(c.any_arch(s).unwrap().idempotency_key, "k1");
}

#[test]
fn with_one_architecture_known_or_none_there_is_one_plain_request() {
    let only = config(&[("rust", Arch::Amd64)]);
    assert!(only.any_arch(spec("rust")).unwrap().alternatives.is_empty());
    let none = config(&[]);
    let one = none.any_arch(spec("rust")).unwrap();
    assert!(one.alternatives.is_empty());
    assert_eq!(one.image, "rust");
}
