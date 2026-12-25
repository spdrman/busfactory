#[path = "common/runner_rig.rs"]
mod rig;

use std::collections::BTreeMap;
use std::path::PathBuf;

use busfactory_depot::cli::{Action, PassengerArgs};
use busfactory_depot::commands::run_with;
use busfactory_depot_core::client::DepotClient;
use busfactory_depot_core::config::{DepotConfig, Image};
use busfactory_depot_core::fake_client::FakeClient;
use busfactory_depot_core::luggage::{pack, LuggageManifest, PackOptions};
use busfactory_depot_core::{ErrorCode, PassengerState};
use reqwest::StatusCode;
use rig::{request, rig, Rig};

const DAY_MS: u64 = 86_400_000;

fn tree(rig: &Rig, name: &str, content: &str) -> (LuggageManifest, PathBuf) {
    let source = rig.dir.path().join(format!("tree-{name}"));
    std::fs::create_dir_all(&source).unwrap();
    std::fs::write(source.join("file"), content).unwrap();
    let archive = rig.dir.path().join(format!("{name}.tar.zst"));
    let manifest = pack(&source, &archive, &PackOptions::default())
        .unwrap()
        .manifest;
    (manifest, archive)
}

async fn staged(rig: &Rig, name: &str, content: &str) -> (String, PathBuf) {
    let (manifest, archive) = tree(rig, name, content);
    rig.client().stage(&manifest, &archive).await.unwrap();
    (manifest.digest(), archive)
}

async fn get(rig: &Rig, url: &str, token: &str) -> (StatusCode, Vec<u8>) {
    let response = rig
        .http
        .get(url)
        .bearer_auth(token)
        .header("depot-protocol", "3")
        .send()
        .await
        .unwrap();
    (response.status(), response.bytes().await.unwrap().to_vec())
}

#[tokio::test]
async fn j588_a_passenger_naming_an_extra_luggage_nobody_staged_is_refused() {
    let rig = rig().await;
    let (main, _) = staged(&rig, "main", "main").await;
    let mut wants = request("a", &[]);
    wants.luggage = Some(main);
    wants.extra_luggage = BTreeMap::from([("APP_DIR".to_string(), "e".repeat(64))]);
    let refused = rig
        .coordinator
        .submit(&rig::operator(), &wants)
        .unwrap_err();
    assert_eq!(refused.code, ErrorCode::LuggageInvalid, "{refused}");
}

#[tokio::test]
async fn j588_the_runner_is_told_about_the_extras_and_can_fetch_each_by_name() {
    let rig = rig().await;
    let (main, _) = staged(&rig, "main", "main").await;
    let (app, app_archive) = staged(&rig, "app", "the app").await;
    let (docs, _) = staged(&rig, "docs", "the docs").await;
    let mut wants = request("a", &[]);
    wants.luggage = Some(main);
    wants.extra_luggage = BTreeMap::from([
        ("APP_DIR".to_string(), app.clone()),
        ("DOCS_DIR".to_string(), docs.clone()),
    ]);
    let a = rig.start(wants).await;

    let (status, body) = get(&rig, &format!("{}/manifest", a.base), &a.token).await;
    assert_eq!(status, StatusCode::OK);
    let manifest: serde_json::Value = serde_json::from_slice(&body).unwrap();
    assert_eq!(manifest["extra_luggage"]["APP_DIR"], app);
    assert_eq!(manifest["extra_luggage"]["DOCS_DIR"], docs);

    let (status, body) = get(
        &rig,
        &format!("{}/luggage/extra/APP_DIR/manifest", a.base),
        &a.token,
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    let served: LuggageManifest = serde_json::from_slice(&body).unwrap();
    assert_eq!(served.digest(), app);

    let (status, body) = get(
        &rig,
        &format!("{}/luggage/extra/APP_DIR/archive", a.base),
        &a.token,
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(body, std::fs::read(app_archive).unwrap());

    let (status, _) = get(
        &rig,
        &format!("{}/luggage/extra/OTHER_DIR/manifest", a.base),
        &a.token,
    )
    .await;
    assert_eq!(status, StatusCode::NOT_FOUND);
    let (status, _) = get(
        &rig,
        &format!("{}/luggage/extra/APP_DIR/manifest", a.base),
        "not-the-token",
    )
    .await;
    assert_eq!(status, StatusCode::UNAUTHORIZED);
}

#[tokio::test]
async fn j588_a_luggage_only_an_unfinished_passenger_names_as_extra_outlives_the_retention() {
    let rig = rig().await;
    let state = rig.coordinator.config().server.state_dir.clone();
    let (app, _) = staged(&rig, "app", "the app").await;
    let (spare, _) = staged(&rig, "spare", "nobody uses this").await;
    let mut wants = request("a", &[]);
    wants.extra_luggage = BTreeMap::from([("APP_DIR".to_string(), app.clone())]);
    wants.execution_timeout_seconds = 80_000;
    let a = rig.start(wants).await;
    assert_eq!(rig.state(a.passenger), PassengerState::Running);

    rig.clock.advance(8 * DAY_MS);
    rig.coordinator.reconcile().await.unwrap();

    let file = |digest: &str| state.join("luggage").join(format!("{digest}.tar.zst"));
    assert!(!file(&spare).exists());
    assert!(file(&app).exists());
}

fn config() -> DepotConfig {
    let mut config = DepotConfig::default();
    config.images.insert(
        "rust".into(),
        Image {
            reference: format!("registry.local/depot-rust@sha256:{}", "0".repeat(64)),
            platform: Default::default(),
            toolchains: Vec::new(),
        },
    );
    config
}

fn source(dir: &std::path::Path, name: &str, content: &str) -> PathBuf {
    let path = dir.join(name);
    std::fs::create_dir_all(&path).unwrap();
    std::fs::write(path.join("file"), content).unwrap();
    path
}

fn passenger(workspace: PathBuf, extra: &[String]) -> PassengerArgs {
    PassengerArgs {
        image: Some("rust".into()),
        cpu: Some("1".into()),
        memory: Some("1GiB".into()),
        workspace: Some(workspace),
        extra_workspaces: extra.to_vec(),
        argv: vec!["npx".into(), "playwright".into(), "test".into()],
        ..PassengerArgs::default()
    }
}

async fn submit(
    dir: &std::path::Path,
    extra: &[String],
) -> (u8, FakeClient, Vec<busfactory_depot_core::PassengerStatus>) {
    let tests = source(dir, "tests", "the specs");
    let mut config = config();
    config.client.workspace_roots = vec![dir.to_path_buf()];
    let fake = FakeClient::new(config.clone());
    let code = run_with(
        Action::Submit(passenger(tests, extra)),
        &config,
        &fake,
        false,
        dir,
    )
    .await;
    let passengers = fake.list(&Default::default()).await.unwrap().passengers;
    (code, fake, passengers)
}

#[tokio::test]
async fn j588_extra_workspace_stages_each_tree_and_names_it_by_its_variable() {
    let dir = tempfile::tempdir().unwrap();
    let app = source(dir.path(), "app", "the app");
    let docs = source(dir.path(), "docs", "the docs");
    let extra = [
        format!("APP_DIR={}", app.display()),
        format!("DOCS_DIR={}", docs.display()),
    ];
    let (code, fake, passengers) = submit(dir.path(), &extra).await;
    assert_eq!(code, 0);
    assert_eq!(passengers.len(), 1);
    let request = fake.status(passengers[0].id).await.unwrap().request;
    assert!(request.luggage.is_some());
    assert_eq!(
        request.extra_luggage.keys().collect::<Vec<_>>(),
        ["APP_DIR", "DOCS_DIR"]
    );
    let digests: std::collections::BTreeSet<_> = request
        .extra_luggage
        .values()
        .chain(request.luggage.as_ref())
        .collect();
    assert_eq!(digests.len(), 3);
}

#[tokio::test]
async fn j588_extra_workspace_that_is_not_name_equals_directory_stops_before_anything_is_sent() {
    let dir = tempfile::tempdir().unwrap();
    let app = source(dir.path(), "app", "the app");
    for bad in [
        app.display().to_string(),
        format!("app-dir={}", app.display()),
        format!("DEPOT_APP={}", app.display()),
        format!("APP_DIR={}", dir.path().join("missing").display()),
        format!("APP_DIR={}", dir.path().join("..").display()),
    ] {
        let (code, _, passengers) = submit(dir.path(), std::slice::from_ref(&bad)).await;
        assert_ne!(code, 0, "{bad}");
        assert!(passengers.is_empty(), "{bad}");
    }
    let (code, _, passengers) = submit(
        dir.path(),
        &[
            format!("APP_DIR={}", app.display()),
            format!("APP_DIR={}", app.display()),
        ],
    )
    .await;
    assert_ne!(code, 0, "one name twice");
    assert!(passengers.is_empty());
}
