#![cfg(unix)]

#[path = "common/runner_rig.rs"]
mod rig;

use std::os::unix::fs::PermissionsExt;
use std::path::PathBuf;

use busfactory_depot_core::api::LuggageNeeds;
use busfactory_depot_core::client::DepotClient;
use busfactory_depot_core::luggage::{pack, LuggageManifest, PackOptions};
use rig::{request, rig_with, Rig};

const TOKEN_A: &str = "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa";
const TOKEN_B: &str = "bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb";

async fn two_principals() -> Rig {
    rig_with(|_, dir| {
        let state = dir.join("state");
        std::fs::create_dir_all(&state).unwrap();
        std::fs::write(state.join("client.token"), TOKEN_A).unwrap();
        let tokens = state.join("tokens.json");
        std::fs::write(
            &tokens,
            serde_json::json!({"tokens": [
                {"principal": "local", "token": TOKEN_A, "operator": true},
                {"principal": "ci", "token": TOKEN_B, "operator": false},
            ]})
            .to_string(),
        )
        .unwrap();
        std::fs::set_permissions(&tokens, std::fs::Permissions::from_mode(0o600)).unwrap();
    })
    .await
}

fn client_for(rig: &Rig, token: &str) -> busfactory_depot::client::HttpClient {
    let file = rig.dir.path().join(format!("{token}.token"));
    std::fs::write(&file, token).unwrap();
    let mut config = busfactory_depot_core::config::DepotConfig::default();
    config.client.url = rig.url.clone();
    config.client.token_file = Some(file);
    busfactory_depot::client::HttpClient::connect(&config).unwrap()
}

fn packed(rig: &Rig, name: &str) -> (LuggageManifest, PathBuf) {
    let tree = rig.dir.path().join(name);
    std::fs::create_dir_all(&tree).unwrap();
    std::fs::write(
        tree.join("secret.txt"),
        b"only the first principal has this",
    )
    .unwrap();
    std::fs::write(tree.join("more.txt"), b"and this one too").unwrap();
    let archive = rig.dir.path().join(format!("{name}.tar.zst"));
    let options = PackOptions {
        no_git: true,
        ..PackOptions::default()
    };
    let packed = pack(&tree, &archive, &options).unwrap();
    (packed.manifest, archive)
}

async fn needs(rig: &Rig, token: &str, manifest: &LuggageManifest) -> LuggageNeeds {
    let answer = rig
        .http
        .post(format!("{}/v1/luggage/{}", rig.url, manifest.digest()))
        .bearer_auth(token)
        .header("depot-protocol", "3")
        .body(serde_json::to_vec(manifest).unwrap())
        .send()
        .await
        .unwrap();
    assert_eq!(answer.status(), 200);
    serde_json::from_slice(&answer.bytes().await.unwrap()).unwrap()
}

async fn head(rig: &Rig, token: &str, manifest: &LuggageManifest) -> u16 {
    rig.http
        .head(format!("{}/v1/luggage/{}", rig.url, manifest.digest()))
        .bearer_auth(token)
        .header("depot-protocol", "3")
        .send()
        .await
        .unwrap()
        .status()
        .as_u16()
}

#[tokio::test]
async fn a_second_principal_is_not_told_the_first_ones_files_are_already_here_1025() {
    let rig = two_principals().await;
    let (manifest, archive) = packed(&rig, "one");
    client_for(&rig, TOKEN_A)
        .stage(&manifest, &archive)
        .await
        .unwrap();

    let answer = needs(&rig, TOKEN_B, &manifest).await;

    assert!(
        answer.staged.is_none() && answer.missing.len() == 2,
        "a principal that never sent the files was told they are staged: {:?}",
        answer.staged
    );
}

#[tokio::test]
async fn a_second_principal_cannot_probe_the_first_ones_luggage_by_digest_1025() {
    let rig = two_principals().await;
    let (manifest, archive) = packed(&rig, "one");
    client_for(&rig, TOKEN_A)
        .stage(&manifest, &archive)
        .await
        .unwrap();

    assert_eq!(head(&rig, TOKEN_A, &manifest).await, 200);
    assert_eq!(head(&rig, TOKEN_B, &manifest).await, 404);
}

#[tokio::test]
async fn a_second_principal_cannot_submit_a_passenger_with_the_first_ones_luggage_1025() {
    let rig = two_principals().await;
    let (manifest, archive) = packed(&rig, "one");
    client_for(&rig, TOKEN_A)
        .stage(&manifest, &archive)
        .await
        .unwrap();
    let mut wanted = request("steal", &[]);
    wanted.luggage = Some(manifest.digest());

    let refused = client_for(&rig, TOKEN_B).submit(&wanted).await;

    assert!(
        refused.is_err(),
        "a passenger of another principal was given this luggage"
    );
}

#[tokio::test]
async fn an_empty_upload_does_not_claim_another_principals_luggage_1025() {
    let rig = two_principals().await;
    let (manifest, archive) = packed(&rig, "one");
    client_for(&rig, TOKEN_A)
        .stage(&manifest, &archive)
        .await
        .unwrap();

    let answer = rig
        .http
        .put(format!("{}/v1/luggage/{}", rig.url, manifest.digest()))
        .bearer_auth(TOKEN_B)
        .header("depot-protocol", "3")
        .send()
        .await
        .unwrap();

    assert_ne!(answer.status(), 200, "the luggage was handed over unseen");
    assert_eq!(head(&rig, TOKEN_B, &manifest).await, 404);
}

#[tokio::test]
async fn a_principal_that_sends_the_same_files_gets_the_luggage_and_the_first_keeps_it_1025() {
    let rig = two_principals().await;
    let (manifest, archive) = packed(&rig, "one");
    client_for(&rig, TOKEN_A)
        .stage(&manifest, &archive)
        .await
        .unwrap();

    client_for(&rig, TOKEN_B)
        .stage(&manifest, &archive)
        .await
        .unwrap();

    assert_eq!(head(&rig, TOKEN_B, &manifest).await, 200);
    assert_eq!(head(&rig, TOKEN_A, &manifest).await, 200);
    let mut wanted = request("own", &[]);
    wanted.luggage = Some(manifest.digest());
    client_for(&rig, TOKEN_B).submit(&wanted).await.unwrap();
}

#[tokio::test]
async fn a_principal_does_not_get_the_luggage_by_sending_only_some_of_the_files_1025() {
    let rig = two_principals().await;
    let (manifest, archive) = packed(&rig, "one");
    client_for(&rig, TOKEN_A)
        .stage(&manifest, &archive)
        .await
        .unwrap();
    let other = {
        let tree = rig.dir.path().join("two");
        std::fs::create_dir_all(&tree).unwrap();
        std::fs::write(
            tree.join("secret.txt"),
            b"only the first principal has this",
        )
        .unwrap();
        std::fs::write(tree.join("mine.txt"), b"b brings this one").unwrap();
        let archive = rig.dir.path().join("two.tar.zst");
        let options = PackOptions {
            no_git: true,
            ..PackOptions::default()
        };
        pack(&tree, &archive, &options).unwrap().manifest
    };

    let answer = needs(&rig, TOKEN_B, &other).await;

    assert!(
        answer.staged.is_none() && answer.missing.len() == 2,
        "a file B never sent was counted as B's: {:?}",
        answer.missing
    );
}

#[tokio::test]
async fn a_second_principal_staging_the_same_tree_is_not_told_it_was_already_there_1025() {
    let rig = two_principals().await;
    let (manifest, archive) = packed(&rig, "one");
    client_for(&rig, TOKEN_A)
        .stage(&manifest, &archive)
        .await
        .unwrap();

    let staged = client_for(&rig, TOKEN_B)
        .stage(&manifest, &archive)
        .await
        .unwrap();

    assert!(
        !staged.already_present,
        "B was told A had already staged this exact tree"
    );
    let again = client_for(&rig, TOKEN_B)
        .stage(&manifest, &archive)
        .await
        .unwrap();
    assert!(again.already_present);
}

#[tokio::test]
async fn a_whole_upload_of_the_same_tree_by_a_second_principal_is_not_told_it_was_already_there_1025(
) {
    let rig = two_principals().await;
    let (manifest, archive) = packed(&rig, "one");
    client_for(&rig, TOKEN_A)
        .stage(&manifest, &archive)
        .await
        .unwrap();
    let json = serde_json::to_vec(&manifest).unwrap();
    let mut body = (json.len() as u64).to_be_bytes().to_vec();
    body.extend(json);
    body.extend(std::fs::read(&archive).unwrap());

    let answer = rig
        .http
        .put(format!("{}/v1/luggage/{}", rig.url, manifest.digest()))
        .bearer_auth(TOKEN_B)
        .header("depot-protocol", "3")
        .body(body)
        .send()
        .await
        .unwrap();

    assert_eq!(answer.status(), 200);
    let said: serde_json::Value = serde_json::from_slice(&answer.bytes().await.unwrap()).unwrap();
    assert_eq!(said["already_present"], false, "{said}");
}
