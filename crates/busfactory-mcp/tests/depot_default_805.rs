mod common;

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Instant;

use busfactory_core::Redactor;
use busfactory_depot_core::client::DepotClient;
use busfactory_depot_core::config::{DepotConfig, Image};
use busfactory_depot_core::fake_client::FakeClient;
use busfactory_depot_core::luggage::LuggageManifest;
use busfactory_depot_core::{Arch, Platform, TicketId};
use busfactory_mcp::{Depot, Server};
use serde_json::{json, Value};

const PROFILES: &str = r#"
[profiles.plain]
cpu = "1"
memory = "1GiB"
execution_timeout_seconds = 600
"#;

struct Rig {
    server: Server,
    fleet: Arc<FakeClient>,
    _home: busfactory_testkit::Xdg,
}

fn rig() -> Rig {
    let (server, home) = common::server(common::caps(), Redactor::new());
    let project: PathBuf = home.path().join("proj").canonicalize().unwrap();
    std::fs::create_dir_all(project.join(".git")).unwrap();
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
    let fleet = Arc::new(FakeClient::new(config.clone()));
    let staging = fleet.clone();
    let server = server.with_depot(Depot {
        client: fleet.clone(),
        config,
        stage: Box::new(move |_root| {
            let fleet = staging.clone();
            Box::pin(async move {
                fleet
                    .stage(&LuggageManifest::new(Vec::new()), Path::new("unused"))
                    .await
                    .map(|s| s.digest)
            })
        }),
    });
    Rig {
        server,
        fleet,
        _home: home,
    }
}

impl Rig {
    fn reply(&self, args: Value) -> (Value, Vec<(String, Arch)>) {
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap();
        let reply = runtime
            .block_on(self.server.call_async(
                None,
                None,
                "depot_submit",
                args.as_object().cloned(),
                Instant::now(),
            ))
            .unwrap();
        assert_ne!(reply.is_error, Some(true), "{reply:?}");
        let body = reply.structured_content.unwrap();
        let id: TicketId = body["ticket_id"].as_str().unwrap().parse().unwrap();
        let status = runtime.block_on(self.fleet.status(id)).unwrap();
        let pairs = status
            .request
            .alternatives
            .iter()
            .map(|a| (a.image.clone(), a.platform.arch))
            .collect();
        (body, pairs)
    }
}

fn call(extra: Value) -> Value {
    let mut base = json!({"workspace": ".", "argv": ["true"], "cpu": "1", "memory": "1GiB"});
    base.as_object_mut()
        .unwrap()
        .extend(extra.as_object().unwrap().clone());
    base
}

#[test]
fn depot_submit_with_no_platform_and_no_profile_carries_both_images_805() {
    let (_, pairs) = rig().reply(call(json!({"idempotency_key": "a"})));
    assert_eq!(
        pairs,
        [
            ("rust".to_string(), Arch::Amd64),
            ("rust-arm64".to_string(), Arch::Arm64)
        ]
    );
}

#[test]
fn depot_submit_with_a_plain_profile_carries_both_images_805() {
    let (_, pairs) = rig().reply(call(json!({"profile": "plain", "idempotency_key": "b"})));
    assert_eq!(pairs.len(), 2);
}

#[test]
fn depot_submit_pins_for_an_arch_gpus_or_an_arch_alias_805() {
    let rig = rig();
    for (n, extra) in [
        json!({"platform": "arm64", "image": "rust-arm64"}),
        json!({"platform": "amd64"}),
        json!({"gpus": 1}),
        json!({"image": "rust-arm64"}),
    ]
    .into_iter()
    .enumerate()
    {
        let mut extra = extra;
        extra["idempotency_key"] = json!(format!("pin-{n}"));
        let (_, pairs) = rig.reply(call(extra.clone()));
        assert!(pairs.is_empty(), "{extra}");
    }
}

#[test]
fn depot_submit_says_so_when_the_image_has_no_partner_and_does_not_refuse_805() {
    let (body, pairs) = rig().reply(call(json!({"image": "lonely", "idempotency_key": "c"})));
    assert!(pairs.is_empty());
    let note = body["note"].as_str().unwrap_or_default();
    assert!(note.contains("lonely") && note.contains("amd64"), "{body}");
}

#[test]
fn depot_submit_says_nothing_extra_for_a_portable_or_a_pinned_passenger_805() {
    let rig = rig();
    let (portable, pairs) = rig.reply(call(json!({"idempotency_key": "d"})));
    assert_eq!(pairs.len(), 2);
    assert!(portable.get("note").is_none());
    let (pinned, _) = rig.reply(call(json!({"platform": "amd64", "idempotency_key": "e"})));
    assert!(pinned.get("note").is_none());
}
