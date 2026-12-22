mod common;

use std::path::Path;
use std::sync::Arc;
use std::time::Instant;

use busfactory_core::Redactor;
use busfactory_devq_core::client::DevqClient;
use busfactory_devq_core::config::{DevqConfig, Image};
use busfactory_devq_core::fake_client::FakeClient;
use busfactory_devq_core::snapshot::SnapshotManifest;
use busfactory_devq_core::{Arch, Platform};
use busfactory_mcp::{Devq, Server};
use serde_json::{json, Value};

const DIGEST: &str = "0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef";

struct Rig {
    server: Server,
    project: std::path::PathBuf,
    _home: busfactory_testkit::Xdg,
}

fn rig() -> Rig {
    let mut config = DevqConfig::default();
    for (alias, arch) in [("rust", Arch::Amd64), ("rust-arm64", Arch::Arm64)] {
        config.images.insert(
            alias.into(),
            Image {
                reference: format!("registry.local/devq-rust@sha256:{DIGEST}"),
                platform: Platform { arch },
            },
        );
    }
    let (server, home) = common::server(common::caps(), Redactor::new());
    let project = home.path().join("proj").canonicalize().unwrap();
    std::fs::create_dir_all(project.join(".git")).unwrap();
    let pool = Arc::new(FakeClient::new(config.clone()));
    let staging = pool.clone();
    let server = server.with_devq(Devq {
        client: pool,
        config,
        stage: Box::new(move |_root| {
            let pool = staging.clone();
            Box::pin(async move {
                pool.stage(&SnapshotManifest::new(Vec::new()), Path::new("unused"))
                    .await
                    .map(|s| s.digest)
            })
        }),
    });
    Rig {
        server,
        project,
        _home: home,
    }
}

impl Rig {
    fn call(
        &self,
        name: &str,
        args: Value,
    ) -> Result<rmcp::model::CallToolResult, rmcp::ErrorData> {
        tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap()
            .block_on(self.server.call_async(
                None,
                None,
                name,
                args.as_object().cloned(),
                Instant::now(),
            ))
    }

    fn submit(&self, extra: Value) -> Result<Value, rmcp::ErrorData> {
        let mut args = json!({"workspace": self.project.to_str().unwrap(), "argv": ["cargo", "test"], "cpu": "1", "memory": "1GiB"});
        args.as_object_mut()
            .unwrap()
            .extend(extra.as_object().unwrap().clone());
        let made = self.call("devq_submit", args)?;
        assert_ne!(made.is_error, Some(true), "{made:?}");
        let id = made.structured_content.unwrap()["job_id"].clone();
        let status = self.call("devq_status", json!({"job_id": id})).unwrap();
        Ok(status.structured_content.unwrap())
    }
}

#[test]
fn an_arm64_alias_is_submitted_for_arm64_and_the_platform_argument_can_say_it_too() {
    let r = rig();
    let by_alias = r.submit(json!({"image": "rust-arm64"})).unwrap();
    assert_eq!(by_alias["request"]["platform"]["arch"], "arm64");
    let by_argument = r
        .submit(json!({"image": "rust-arm64", "platform": "arm64", "idempotency_key": "p2"}))
        .unwrap();
    assert_eq!(by_argument["request"]["platform"]["arch"], "arm64");
}

#[test]
fn the_platform_argument_is_one_of_the_two_architectures_and_nothing_else() {
    let r = rig();
    for bad in [json!("any"), json!("riscv"), json!(7)] {
        let e = r.call("devq_submit", json!({"workspace": r.project.to_str().unwrap(), "argv": ["x"], "cpu": "1", "memory": "1GiB", "platform": bad})).unwrap_err();
        assert_eq!(e.code.0, -32602);
    }
}
