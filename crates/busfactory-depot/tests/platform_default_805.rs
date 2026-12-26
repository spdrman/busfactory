#![allow(clippy::disallowed_methods)]
use std::path::Path;

use busfactory_depot::cli::{Action, DepotCli, PassengerArgs};
use busfactory_depot::commands::run_with;
use busfactory_depot_core::api::ListQuery;
use busfactory_depot_core::client::DepotClient;
use busfactory_depot_core::config::{DepotConfig, Image, PassengerSpec};
use busfactory_depot_core::fake_client::FakeClient;
use busfactory_depot_core::{Arch, PassengerRequest, PassengerStatus, Platform};
use clap::Parser;

const PROFILES: &str = r#"
[profiles.plain]
cpu = "1"
memory = "1GiB"
execution_timeout_seconds = 600

[profiles.pin-arm]
cpu = "1"
memory = "1GiB"
execution_timeout_seconds = 600
platform = "arm64"

[profiles.gpu]
cpu = "1"
memory = "1GiB"
execution_timeout_seconds = 600
gpus = 1

[profiles.cached]
cpu = "1"
memory = "1GiB"
execution_timeout_seconds = 600
cache_key = "branch"

[profiles.lonely]
cpu = "1"
memory = "1GiB"
execution_timeout_seconds = 600
image = "lonely"

[profiles.named-arm]
cpu = "1"
memory = "1GiB"
execution_timeout_seconds = 600
image = "rust-arm64"
"#;

fn config() -> DepotConfig {
    let mut config = DepotConfig::parse(PROFILES).unwrap();
    for (alias, arch) in [
        ("rust", Arch::Amd64),
        ("rust-arm64", Arch::Arm64),
        ("lonely", Arch::Amd64),
    ] {
        config.images.insert(
            alias.into(),
            Image {
                reference: format!("registry.local/depot-rust@sha256:{}", "a".repeat(64)),
                platform: Platform { arch },
                toolchains: Vec::new(),
            },
        );
    }
    config
}

fn spec() -> PassengerSpec {
    PassengerSpec {
        argv: vec!["cargo".into(), "test".into()],
        cpu: Some("1".into()),
        memory: Some("1GiB".into()),
        idempotency_key: Some("key-805".into()),
        ..PassengerSpec::default()
    }
}

fn pairs(request: &PassengerRequest) -> Vec<(String, Arch)> {
    request
        .alternatives
        .iter()
        .map(|a| (a.image.clone(), a.platform.arch))
        .collect()
}

fn both() -> Vec<(String, Arch)> {
    vec![
        ("rust".to_string(), Arch::Amd64),
        ("rust-arm64".to_string(), Arch::Arm64),
    ]
}

#[test]
fn no_platform_anywhere_and_a_paired_image_gives_both_images_805() {
    let request = config().request(spec()).unwrap();
    assert_eq!(pairs(&request), both());
    assert_eq!(request.image, "rust");
}

#[test]
fn a_named_paired_image_and_a_plain_profile_are_portable_too_805() {
    let named = config()
        .request(PassengerSpec {
            image: Some("rust".into()),
            ..spec()
        })
        .unwrap();
    assert_eq!(pairs(&named), both());
    let plain = config()
        .request(PassengerSpec {
            profile: Some("plain".into()),
            cpu: None,
            memory: None,
            ..spec()
        })
        .unwrap();
    assert_eq!(pairs(&plain), both());
}

#[test]
fn an_explicit_arch_by_flag_pins_805() {
    for arch in [Arch::Amd64, Arch::Arm64] {
        let image = if arch == Arch::Amd64 {
            "rust"
        } else {
            "rust-arm64"
        };
        let request = config()
            .request(PassengerSpec {
                platform: Some(Platform { arch }),
                image: Some(image.into()),
                ..spec()
            })
            .unwrap();
        assert!(request.alternatives.is_empty(), "{arch:?}");
        assert_eq!(request.platform.arch, arch);
    }
}

#[test]
fn an_arch_in_the_profile_pins_805() {
    let mut config = config();
    config.profiles.get_mut("pin-arm").unwrap().image = Some("rust-arm64".into());
    let request = config
        .request(PassengerSpec {
            profile: Some("pin-arm".into()),
            ..spec()
        })
        .unwrap();
    assert!(request.alternatives.is_empty());
    assert_eq!(request.platform.arch, Arch::Arm64);
}

#[test]
fn gpus_by_flag_or_by_profile_pin_805() {
    let by_flag = config()
        .request(PassengerSpec { gpus: 1, ..spec() })
        .unwrap();
    assert!(by_flag.alternatives.is_empty());
    assert_eq!(by_flag.platform.arch, Arch::Amd64);
    let by_profile = config()
        .request(PassengerSpec {
            profile: Some("gpu".into()),
            ..spec()
        })
        .unwrap();
    assert!(by_profile.alternatives.is_empty());
}

#[test]
fn naming_an_arch_specific_alias_pins_to_that_arch_805() {
    let by_flag = config()
        .request(PassengerSpec {
            image: Some("rust-arm64".into()),
            ..spec()
        })
        .unwrap();
    assert!(by_flag.alternatives.is_empty());
    assert_eq!(by_flag.platform.arch, Arch::Arm64);
    let by_profile = config()
        .request(PassengerSpec {
            profile: Some("named-arm".into()),
            ..spec()
        })
        .unwrap();
    assert!(by_profile.alternatives.is_empty());
    assert_eq!(by_profile.platform.arch, Arch::Arm64);
}

#[test]
fn an_image_without_a_partner_falls_back_to_its_own_arch_and_is_never_refused_805() {
    let config = config();
    let request = config
        .request(PassengerSpec {
            image: Some("lonely".into()),
            ..spec()
        })
        .unwrap();
    assert!(request.alternatives.is_empty());
    assert_eq!(request.image, "lonely");
    assert_eq!(request.platform.arch, Arch::Amd64);
    assert!(config.admit(&request).is_ok());
}

#[test]
fn required_labels_cache_key_parcels_disk_and_class_survive_the_default_805() {
    let request = config()
        .request(PassengerSpec {
            requires: vec!["fast".into()],
            cache_key: Some("repo-main".into()),
            disk: Some("5GiB".into()),
            class: Some("lint".into()),
            parcels: vec![busfactory_depot_core::ParcelPattern {
                glob: "target/*.json".into(),
                required: false,
            }],
            ..spec()
        })
        .unwrap();
    assert_eq!(pairs(&request), both());
    assert_eq!(request.requires, ["fast"]);
    assert_eq!(request.cache_key.as_deref(), Some("repo-main"));
    assert_eq!(request.disk_bytes, Some(5 << 30));
    assert_eq!(request.class.as_deref(), Some("lint"));
    assert_eq!(request.parcels.len(), 1);
    assert_eq!(request.arms().len(), 2);
    assert!(request
        .arms()
        .iter()
        .all(|arm| arm.cache_key == request.cache_key));
}

struct Rig {
    source: tempfile::TempDir,
    sessions: tempfile::TempDir,
    fake: FakeClient,
    config: DepotConfig,
}

fn rig() -> Rig {
    let source = tempfile::tempdir().unwrap();
    std::fs::write(source.path().join("main.rs"), "fn main() {}").unwrap();
    assert!(std::process::Command::new("git")
        .args(["init", "-q"])
        .current_dir(source.path())
        .status()
        .unwrap()
        .success());
    let mut config = config();
    config.client.workspace_roots = vec![source.path().to_path_buf()];
    Rig {
        source,
        sessions: tempfile::tempdir().unwrap(),
        fake: FakeClient::new(config.clone()),
        config,
    }
}

fn args(rig: &Rig, flags: &[&str]) -> PassengerArgs {
    let mut line = vec![
        "depot",
        "submit",
        "--cpu",
        "1",
        "--memory",
        "1GiB",
        "--workspace",
    ];
    line.push(rig.source.path().to_str().unwrap());
    line.extend(flags);
    line.extend(["--", "cargo", "test"]);
    match DepotCli::try_parse_from(line).unwrap().action {
        Some(Action::Submit(passenger)) => passenger,
        _ => panic!("not a submit"),
    }
}

fn submitted(rig: &Rig, flags: &[&str]) -> PassengerStatus {
    let code = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap()
        .block_on(run_with(
            Action::Submit(args(rig, flags)),
            &rig.config,
            &rig.fake,
            false,
            Path::new(rig.sessions.path()),
        ));
    assert_eq!(code, 0, "{flags:?}");
    let all = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap()
        .block_on(rig.fake.list(&ListQuery::default()))
        .unwrap()
        .passengers;
    assert_eq!(all.len(), 1, "{flags:?}");
    all.into_iter().next().unwrap()
}

#[test]
fn submit_with_no_platform_makes_one_passenger_with_both_images_805() {
    let status = submitted(&rig(), &[]);
    assert_eq!(pairs(&status.request), both());
}

#[test]
fn the_command_a_switchboard_rule_writes_makes_a_portable_passenger_805() {
    let status = submitted(&rig(), &["--profile", "plain"]);
    assert_eq!(pairs(&status.request), both());
}

#[test]
fn submit_pins_for_an_explicit_arch_gpus_or_an_arch_alias_805() {
    for flags in [
        &["--platform", "amd64"][..],
        &["--platform", "arm64", "--image", "rust-arm64"],
        &["--gpus", "1"],
        &["--image", "rust-arm64"],
    ] {
        let status = submitted(&rig(), flags);
        assert!(status.request.alternatives.is_empty(), "{flags:?}");
    }
}

#[test]
fn an_explicit_platform_any_still_makes_both_images_805() {
    let status = submitted(&rig(), &["--platform", "any"]);
    assert_eq!(pairs(&status.request), both());
}

#[test]
fn an_image_without_a_partner_is_submitted_pinned_and_not_refused_805() {
    let status = submitted(&rig(), &["--image", "lonely"]);
    assert!(status.request.alternatives.is_empty());
    assert_eq!(status.request.image, "lonely");
}

#[test]
fn naming_an_arch_with_a_paired_image_picks_the_partner_for_that_arch_805() {
    let config = config();
    for (flag, image) in [(Arch::Arm64, "rust-arm64"), (Arch::Amd64, "rust")] {
        let request = config
            .request(PassengerSpec {
                image: Some("rust".into()),
                platform: Some(Platform { arch: flag }),
                ..spec()
            })
            .unwrap();
        assert_eq!(request.image, image);
        assert_eq!(request.platform.arch, flag);
        assert!(request.alternatives.is_empty());
        assert!(config.admit(&request).is_ok());
    }
}

#[test]
fn a_profile_that_names_an_arch_picks_the_partner_of_its_default_image_805() {
    let config = config();
    let request = config
        .request(PassengerSpec {
            profile: Some("pin-arm".into()),
            ..spec()
        })
        .unwrap();
    assert_eq!(request.image, "rust-arm64");
    assert_eq!(request.platform.arch, Arch::Arm64);
    assert!(config.admit(&request).is_ok());
}

#[test]
fn an_alias_that_names_the_other_arch_stays_a_refusal_with_a_clear_sentence_805() {
    let config = config();
    let request = config
        .request(PassengerSpec {
            image: Some("rust-arm64".into()),
            platform: Some(Platform { arch: Arch::Amd64 }),
            ..spec()
        })
        .unwrap();
    assert_eq!(request.image, "rust-arm64");
    let said = config.admit(&request).unwrap_err().to_string();
    assert!(
        said.contains("rust-arm64") && said.contains("--platform"),
        "{said}"
    );
}

#[test]
fn submit_with_an_image_and_the_other_arch_sends_the_partner_805() {
    let status = submitted(&rig(), &["--image", "rust", "--platform", "arm64"]);
    assert_eq!(status.request.image, "rust-arm64");
    assert_eq!(status.request.platform.arch, Arch::Arm64);
}

#[test]
fn submit_with_an_image_and_the_other_arch_sends_the_partner_without_the_clients_images_805() {
    let mut rig = rig();
    rig.config.images.clear();
    let status = submitted(&rig, &["--image", "rust", "--platform", "arm64"]);
    assert_eq!(status.request.image, "rust-arm64");
}

#[test]
fn a_family_with_only_arch_named_aliases_resolves_for_each_arch_805() {
    let mut config = config();
    for (alias, arch) in [("pw-amd64", Arch::Amd64), ("pw-arm64", Arch::Arm64)] {
        config.images.insert(
            alias.into(),
            Image {
                reference: format!("registry.local/depot-pw@sha256:{}", "b".repeat(64)),
                platform: Platform { arch },
                toolchains: Vec::new(),
            },
        );
    }
    for (arch, image) in [(Arch::Amd64, "pw-amd64"), (Arch::Arm64, "pw-arm64")] {
        let request = config
            .request(PassengerSpec {
                image: Some("pw".into()),
                platform: Some(Platform { arch }),
                ..spec()
            })
            .unwrap();
        assert_eq!(request.image, image);
        assert!(config.admit(&request).is_ok());
    }
    let portable = config
        .request(PassengerSpec {
            image: Some("pw".into()),
            ..spec()
        })
        .unwrap();
    assert_eq!(portable.alternatives.len(), 2);
}
