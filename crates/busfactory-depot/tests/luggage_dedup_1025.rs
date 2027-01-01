#![cfg(unix)]

#[path = "common/runner_rig.rs"]
mod rig;

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Arc;

use busfactory_depot_core::client::DepotClient;
use busfactory_depot_core::luggage::{pack, unpack, LuggageLimits, LuggageManifest, PackOptions};
use rig::{digest, request, rig_with, Rig};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};

const DAY_MS: u64 = 86_400_000;
const HOUR_MS: u64 = 3_600_000;
const SHARED: usize = 1024 * 1024;

fn noise(bytes: usize, seed: u64) -> Vec<u8> {
    let mut state = seed
        .wrapping_mul(2)
        .wrapping_add(1)
        .wrapping_mul(0x9E37_79B9_7F4A_7C15);
    (0..bytes)
        .map(|_| {
            state ^= state << 13;
            state ^= state >> 7;
            state ^= state << 17;
            (state >> 24) as u8
        })
        .collect()
}

fn tree(rig: &Rig, name: &str, unique: u64) -> PathBuf {
    let tree = rig.dir.path().join(name);
    std::fs::create_dir_all(&tree).unwrap();
    std::fs::write(tree.join("shared.bin"), noise(SHARED, 1)).unwrap();
    std::fs::write(tree.join("unique.bin"), noise(4096, 100 + unique)).unwrap();
    tree
}

fn packed(rig: &Rig, tree: &Path) -> (LuggageManifest, PathBuf) {
    static ARCHIVES: AtomicU64 = AtomicU64::new(0);
    let archive = rig.dir.path().join(format!(
        "{}-{}.tar.zst",
        tree.file_name().unwrap().to_string_lossy(),
        ARCHIVES.fetch_add(1, Ordering::Relaxed)
    ));
    let options = PackOptions {
        no_git: true,
        ..PackOptions::default()
    };
    let packed = pack(tree, &archive, &options).unwrap();
    (packed.manifest, archive)
}

async fn staged(rig: &Rig, tree: &Path) -> String {
    let (manifest, archive) = packed(rig, tree);
    rig.client().stage(&manifest, &archive).await.unwrap();
    manifest.digest()
}

fn files_under(dir: &Path) -> Vec<PathBuf> {
    let mut found = Vec::new();
    for entry in std::fs::read_dir(dir).into_iter().flatten().flatten() {
        let path = entry.path();
        if path.is_dir() {
            found.extend(files_under(&path));
        } else {
            found.push(path);
        }
    }
    found
}

fn luggage_dir(rig: &Rig) -> PathBuf {
    rig.coordinator.config().server.blob_dir().join("luggage")
}

fn disk_bytes(rig: &Rig) -> u64 {
    files_under(&luggage_dir(rig))
        .iter()
        .map(|f| std::fs::metadata(f).unwrap().len())
        .sum()
}

fn stored_objects(rig: &Rig) -> usize {
    files_under(&luggage_dir(rig).join("objects")).len()
}

fn token(rig: &Rig) -> String {
    std::fs::read_to_string(rig.dir.path().join("state").join("client.token"))
        .unwrap()
        .trim()
        .to_string()
}

async fn counting(rig: &Rig) -> (String, Arc<AtomicU64>) {
    let upstream = rig.url.trim_start_matches("http://").to_string();
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("http://{}", listener.local_addr().unwrap());
    let sent = Arc::new(AtomicU64::new(0));
    let counted = sent.clone();
    tokio::spawn(async move {
        loop {
            let Ok((client, _)) = listener.accept().await else {
                return;
            };
            let server = TcpStream::connect(&upstream).await.unwrap();
            let (mut from_client, mut to_client) = client.into_split();
            let (mut from_server, mut to_server) = server.into_split();
            let counted = counted.clone();
            tokio::spawn(async move {
                let mut chunk = vec![0u8; 64 * 1024];
                loop {
                    let n = from_client.read(&mut chunk).await.unwrap_or(0);
                    if n == 0 {
                        let _ = to_server.shutdown().await;
                        return;
                    }
                    counted.fetch_add(n as u64, Ordering::Relaxed);
                    if to_server.write_all(&chunk[..n]).await.is_err() {
                        return;
                    }
                }
            });
            tokio::spawn(async move {
                let _ = tokio::io::copy(&mut from_server, &mut to_client).await;
            });
        }
    });
    (url, sent)
}

async fn runner_archive(rig: &Rig, luggage: &str, manifest: &LuggageManifest, into: &Path) {
    let mut wanted = request(&format!("archive-{luggage}"), &[]);
    wanted.luggage = Some(luggage.into());
    let trip = rig.start(wanted).await;
    let answer = rig
        .http
        .get(format!("{}/luggage/archive", trip.base))
        .bearer_auth(&trip.token)
        .header("depot-protocol", "3")
        .send()
        .await
        .unwrap();
    assert_eq!(answer.status(), 200);
    let archive = rig.dir.path().join(format!("fetched-{luggage}.tar.zst"));
    std::fs::write(&archive, answer.bytes().await.unwrap()).unwrap();
    unpack(
        &archive,
        manifest,
        luggage,
        Some(into),
        &LuggageLimits::default(),
    )
    .unwrap();
}

#[tokio::test]
async fn similar_luggage_is_kept_once_not_once_per_upload_1025() {
    let rig = rig_with(|_, _| {}).await;
    let first = tree(&rig, "t0", 0);
    let (_, one_archive) = packed(&rig, &first);
    let one = std::fs::metadata(one_archive).unwrap().len();
    for n in 0..12 {
        staged(&rig, &tree(&rig, &format!("t{n}"), n)).await;
    }

    let held = disk_bytes(&rig);

    assert!(
        held < one * 2,
        "12 similar luggage take {held} bytes on disk, one tarball is {one}"
    );
}

#[tokio::test]
async fn a_similar_luggage_uploads_only_what_the_coordinator_lacks_1025() {
    let rig = rig_with(|_, _| {}).await;
    staged(&rig, &tree(&rig, "first", 1)).await;
    let (url, sent) = counting(&rig).await;
    let mut config = busfactory_depot_core::config::DepotConfig::default();
    config.client.url = url;
    config.client.token_file = Some(rig.dir.path().join("state").join("client.token"));
    let client = busfactory_depot::client::HttpClient::connect(&config).unwrap();
    let (manifest, archive) = packed(&rig, &tree(&rig, "second", 2));

    client.stage(&manifest, &archive).await.unwrap();

    let uploaded = sent.load(Ordering::Relaxed);
    assert!(
        uploaded < (SHARED as u64) / 8,
        "a luggage sharing a {SHARED} byte file sent {uploaded} bytes"
    );
    assert!(rig.coordinator.has_luggage(&manifest.digest()).unwrap());
}

#[tokio::test]
async fn deduplicated_luggage_still_reaches_a_runner_as_a_verified_archive_1025() {
    let rig = rig_with(|_, _| {}).await;
    staged(&rig, &tree(&rig, "first", 1)).await;
    let second = tree(&rig, "second", 2);
    let (manifest, _) = packed(&rig, &second);
    let id = staged(&rig, &second).await;

    let into = rig.dir.path().join("unpacked");
    runner_archive(&rig, &id, &manifest, &into).await;

    assert_eq!(
        std::fs::read(into.join("shared.bin")).unwrap(),
        noise(SHARED, 1)
    );
    assert_eq!(
        std::fs::read(into.join("unique.bin")).unwrap(),
        noise(4096, 102)
    );
    assert!(
        !luggage_dir(&rig).join(format!("{id}.tar.zst")).exists(),
        "the coordinator kept a whole tarball for it"
    );
}

#[tokio::test]
async fn luggage_stored_as_a_whole_tarball_keeps_working_1025() {
    let rig = rig_with(|_, _| {}).await;
    let old = tree(&rig, "old", 3);
    let (manifest, archive) = packed(&rig, &old);
    let id = manifest.digest();
    let json = serde_json::to_vec(&manifest).unwrap();
    let mut body = (json.len() as u64).to_be_bytes().to_vec();
    body.extend(json);
    body.extend(std::fs::read(&archive).unwrap());
    let answer = rig
        .http
        .put(format!("{}/v1/luggage/{id}", rig.url))
        .bearer_auth(token(&rig))
        .header("depot-protocol", "3")
        .body(body)
        .send()
        .await
        .unwrap();
    assert_eq!(answer.status(), 200);

    let into = rig.dir.path().join("unpacked-old");
    runner_archive(&rig, &id, &manifest, &into).await;

    assert_eq!(
        std::fs::read(into.join("shared.bin")).unwrap(),
        noise(SHARED, 1)
    );
}

#[tokio::test]
async fn a_shared_file_survives_until_the_last_luggage_naming_it_expires_1025() {
    let rig = rig_with(|_, _| {}).await;
    let first = tree(&rig, "first", 1);
    staged(&rig, &first).await;
    rig.clock.advance(5 * DAY_MS);
    let second = tree(&rig, "second", 2);
    let (manifest, _) = packed(&rig, &second);
    let id = staged(&rig, &second).await;
    assert_eq!(
        stored_objects(&rig),
        3,
        "shared, and one more for each luggage"
    );

    rig.clock.advance(3 * DAY_MS);
    rig.tick().await;

    assert_eq!(
        stored_objects(&rig),
        2,
        "the first luggage is past its retention"
    );
    let into = rig.dir.path().join("unpacked");
    runner_archive(&rig, &id, &manifest, &into).await;
    assert_eq!(
        std::fs::read(into.join("shared.bin")).unwrap(),
        noise(SHARED, 1)
    );

    rig.clock.advance(6 * DAY_MS);
    rig.tick().await;

    assert_eq!(stored_objects(&rig), 0, "nothing names them any more");
}

#[tokio::test]
async fn an_uploaded_file_nobody_names_is_collected_only_after_the_grace_1025() {
    let rig = rig_with(|_, _| {}).await;
    let content = noise(2048, 9);
    let frame = zstd::bulk::compress(&content, 3).unwrap();
    let mut body = digest(&content).into_bytes();
    body.extend((frame.len() as u64).to_be_bytes());
    body.extend(frame);

    let answer = rig
        .http
        .put(format!("{}/v1/luggage/objects", rig.url))
        .bearer_auth(token(&rig))
        .header("depot-protocol", "3")
        .body(body)
        .send()
        .await
        .unwrap();
    assert_eq!(answer.status(), 200);
    assert_eq!(stored_objects(&rig), 1);

    rig.clock.advance(HOUR_MS / 2);
    rig.tick().await;
    assert_eq!(stored_objects(&rig), 1, "its luggage may be on the way");

    rig.clock.advance(2 * HOUR_MS);
    rig.tick().await;
    assert_eq!(stored_objects(&rig), 0);
}
