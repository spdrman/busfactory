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
    fn submit(&self, args: Value) -> Value {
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
        if reply.is_error == Some(true) {
            return Value::Null;
        }
        let id: TicketId = reply.structured_content.unwrap()["ticket_id"]
            .as_str()
            .unwrap()
            .parse()
            .unwrap();
        serde_json::to_value(runtime.block_on(self.fleet.status(id)).unwrap().request).unwrap()
    }
}

#[test]
fn the_queue_argument_reaches_the_request_964() {
    let request = rig().submit(
        json!({"workspace": ".", "argv": ["true"], "profile": "plain", "queue": "bench", "idempotency_key": "a"}),
    );
    assert_eq!(request["queue"], "bench");
}

#[test]
fn no_queue_argument_leaves_the_request_as_it_was_964() {
    let request = rig().submit(
        json!({"workspace": ".", "argv": ["true"], "profile": "plain", "idempotency_key": "b"}),
    );
    assert!(request.get("queue").is_none());
}

#[test]
fn a_queue_that_is_not_a_plain_name_is_refused_964() {
    let rig = rig();
    assert!(!rig
        .submit(json!({"workspace": ".", "argv": ["true"], "profile": "plain", "queue": "bench", "idempotency_key": "c"}))
        .is_null());
    assert!(rig
        .submit(json!({"workspace": ".", "argv": ["true"], "profile": "plain", "queue": "Not A Name", "idempotency_key": "d"}))
        .is_null());
}
