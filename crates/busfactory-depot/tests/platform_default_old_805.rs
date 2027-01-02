use busfactory_depot::cli::DepotCli;
use busfactory_depot_core::client::DepotClient;
use busfactory_depot_core::config::{DepotConfig, Image, PassengerSpec};
use busfactory_depot_core::fake_client::FakeClient;
use busfactory_depot_core::fallback::submit_portable;
use busfactory_depot_core::{Arch, ErrorCode, Platform};
use clap::Parser;

fn config() -> DepotConfig {
    let mut config = DepotConfig::default();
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

#[test]
fn an_image_without_a_partner_gets_one_plain_line_naming_it_and_its_arch_805() {
    let (request, note) = config()
        .request_noted(PassengerSpec {
            image: Some("lonely".into()),
            ..spec()
        })
        .unwrap();
    assert!(request.alternatives.is_empty());
    let note = note.unwrap();
    assert!(note.contains("lonely") && note.contains("amd64"), "{note}");
    assert!(!note.contains('\n'));
}

#[test]
fn no_line_for_a_pair_an_arch_alias_an_explicit_arch_or_gpus_805() {
    for spec in [
        spec(),
        PassengerSpec {
            image: Some("rust-arm64".into()),
            ..spec()
        },
        PassengerSpec {
            platform: Some(Platform { arch: Arch::Amd64 }),
            image: Some("lonely".into()),
            ..spec()
        },
        PassengerSpec {
            gpus: 1,
            image: Some("lonely".into()),
            ..spec()
        },
    ] {
        let (_, note) = config().request_noted(spec).unwrap();
        assert_eq!(note, None);
    }
}

#[tokio::test]
async fn a_coordinator_that_cannot_place_both_images_gets_the_old_single_arch_request_805() {
    let config = config();
    let client = FakeClient::new(config.clone());
    client.older_coordinator();
    let request = config.request(spec()).unwrap();
    assert_eq!(request.alternatives.len(), 2);
    let (reply, note) = submit_portable(&client, &request, true, None)
        .await
        .unwrap();
    let status = client.status(reply.ticket_id).await.unwrap();
    assert!(status.request.alternatives.is_empty());
    assert_eq!(status.request.image, "rust");
    assert_eq!(status.request.platform.arch, Arch::Amd64);
    assert_eq!(status.request.idempotency_key, request.idempotency_key);
    assert!(note.is_some_and(|n| n.contains("older")));
}

#[tokio::test]
async fn an_explicit_any_against_an_older_coordinator_still_stops_with_the_error_805() {
    let config = config();
    let client = FakeClient::new(config.clone());
    client.older_coordinator();
    let request = config.request(spec()).unwrap();
    let error = submit_portable(&client, &request, false, None)
        .await
        .unwrap_err();
    assert_eq!(error.code, ErrorCode::InvalidArgument);
    assert!(error.message.contains("older than this client"));
}

#[tokio::test]
async fn an_older_coordinator_does_not_change_a_pinned_submit_805() {
    let config = config();
    let client = FakeClient::new(config.clone());
    client.older_coordinator();
    let request = config.request(PassengerSpec { gpus: 1, ..spec() }).unwrap();
    let (_, note) = submit_portable(&client, &request, true, None)
        .await
        .unwrap();
    assert_eq!(note, None);
}

#[test]
fn the_help_text_says_any_is_the_default_805() {
    let help = DepotCli::try_parse_from(["depot", "run", "--help"])
        .unwrap_err()
        .to_string();
    assert!(help.contains("default: any"), "{help}");
}

fn image(arch: Arch) -> Image {
    Image {
        reference: format!("registry.local/depot-rust@sha256:{}", "a".repeat(64)),
        platform: Platform { arch },
        toolchains: Vec::new(),
    }
}

#[test]
fn no_line_when_the_image_list_was_not_read_805() {
    let (request, note) = DepotConfig::default().request_noted(spec()).unwrap();
    assert!(request.alternatives.is_empty());
    assert_eq!(note, None);
}

#[test]
fn no_line_for_a_mistyped_alias_805() {
    let (_, note) = config()
        .request_noted(PassengerSpec {
            image: Some("rsut".into()),
            ..spec()
        })
        .unwrap();
    assert_eq!(note, None);
}

#[test]
fn no_line_for_a_live_arch_alias_that_does_not_end_in_the_arch_805() {
    let mut config = config();
    config
        .images
        .insert("pw-arm64-next".into(), image(Arch::Arm64));
    let (request, note) = config
        .request_noted(PassengerSpec {
            image: Some("pw-arm64-next".into()),
            ..spec()
        })
        .unwrap();
    assert_eq!(request.platform.arch, Arch::Arm64);
    assert_eq!(note, None);
}
