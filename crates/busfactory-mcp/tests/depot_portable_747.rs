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
[profiles.portable]
cpu = "1"
memory = "1GiB"
execution_timeout_seconds = 600
image = "rust"
platform = "any"

[profiles.plain]
cpu = "1"
memory = "1GiB"
execution_timeout_seconds = 600
image = "rust"
"#;

struct Rig {
    server: Server,
    fleet: Arc<FakeClient>,
    _home: busfactory_testkit::Xdg,
}

fn rig() -> Rig {
    rig_with(true)
}

fn rig_with(images_in_client_config: bool) -> Rig {
    let (server, home) = common::server(common::caps(), Redactor::new());
    let project: PathBuf = home.path().join("proj").canonicalize().unwrap();
    std::fs::create_dir_all(project.join(".git")).unwrap();
    let mut config = DepotConfig::parse(PROFILES).unwrap();
    for (alias, arch) in [("rust", Arch::Amd64), ("rust-arm64", Arch::Arm64)] {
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
    if !images_in_client_config {
        config.images.clear();
    }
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
    fn submitted(&self, args: Value) -> Vec<(String, Arch)> {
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
        let id: TicketId = reply.structured_content.unwrap()["ticket_id"]
            .as_str()
            .unwrap()
            .parse()
            .unwrap();
        let status = runtime.block_on(self.fleet.status(id)).unwrap();
        status
            .request
            .alternatives
            .iter()
            .map(|a| (a.image.clone(), a.platform.arch))
            .collect()
    }
}

#[test]
fn a_profile_that_says_any_gives_a_portable_passenger_through_the_mcp_server_747() {
    let rig = rig();
    let alternatives = rig.submitted(
        json!({"workspace": ".", "argv": ["true"], "profile": "portable", "idempotency_key": "a"}),
    );
    assert_eq!(
        alternatives,
        [
            ("rust".to_string(), Arch::Amd64),
            ("rust-arm64".to_string(), Arch::Arm64)
        ]
    );
}

#[test]
fn an_explicit_platform_pins_and_a_plain_profile_is_portable_through_the_mcp_server_747() {
    let rig = rig();
    let flagged = rig.submitted(json!({"workspace": ".", "argv": ["true"], "profile": "portable", "platform": "amd64", "idempotency_key": "b"}));
    assert!(flagged.is_empty());
    let plain = rig.submitted(
        json!({"workspace": ".", "argv": ["true"], "profile": "plain", "idempotency_key": "c"}),
    );
    assert_eq!(plain.len(), 2);
}

#[test]
fn a_server_without_an_image_list_uses_the_fleets_pair_747() {
    let alternatives = rig_with(false).submitted(
        json!({"workspace": ".", "argv": ["true"], "profile": "portable", "idempotency_key": "d"}),
    );
    assert_eq!(alternatives.len(), 2, "{alternatives:?}");
}
