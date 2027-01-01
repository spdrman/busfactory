#![cfg(unix)]

#[path = "common/runner_rig.rs"]
mod rig;

use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

use busfactory_depot_core::client::DepotClient;
use busfactory_depot_core::luggage::{pack, unpack, LuggageLimits, LuggageManifest, PackOptions};
use rig::{digest, request, rig_with, Rig, Trip};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};

const DAY_MS: u64 = 86_400_000;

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

fn token(rig: &Rig) -> String {
    std::fs::read_to_string(rig.dir.path().join("state").join("client.token"))
        .unwrap()
        .trim()
        .to_string()
}

fn blobs(rig: &Rig) -> PathBuf {
    rig.coordinator.config().server.blob_dir().to_path_buf()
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

fn objects(rig: &Rig) -> usize {
    files_under(&blobs(rig).join("luggage").join("objects")).len()
}

async fn legacy_put(rig: &Rig, manifest: &LuggageManifest, archive: &Path) {
    let json = serde_json::to_vec(manifest).unwrap();
    let mut body = (json.len() as u64).to_be_bytes().to_vec();
    body.extend(json);
    body.extend(std::fs::read(archive).unwrap());
    let answer = rig
        .http
        .put(format!("{}/v1/luggage/{}", rig.url, manifest.digest()))
        .bearer_auth(token(rig))
        .header("depot-protocol", "3")
        .body(body)
        .send()
        .await
        .unwrap();
    assert_eq!(answer.status(), 200);
}

async fn fetch(rig: &Rig, trip: &Trip) -> (u16, Option<u64>, Vec<u8>) {
    let answer = rig
        .http
        .get(format!("{}/luggage/archive", trip.base))
        .bearer_auth(&trip.token)
        .header("depot-protocol", "3")
        .send()
        .await
        .unwrap();
    let status = answer.status().as_u16();
    let length = answer
        .headers()
        .get("content-length")
        .and_then(|v| v.to_str().ok())
        .and_then(|v| v.parse().ok());
    let body = match answer.bytes().await {
        Ok(b) => b.to_vec(),
        Err(_) => Vec::new(),
    };
    (status, length, body)
}

async fn start(rig: &Rig, key: &str, luggage: &str) -> Trip {
    let mut wanted = request(key, &[]);
    wanted.luggage = Some(luggage.into());
    rig.start(wanted).await
}

async fn done(rig: &Rig, trip: &Trip) {
    let report = trip.exited(rig, 0);
    rig.report(trip, &report).await;
    rig.finish(trip, 0).await;
}

fn odd_tree(root: &Path) {
    std::fs::create_dir_all(root.join("b")).unwrap();
    std::fs::write(root.join("a.txt"), b"same content").unwrap();
    std::fs::write(root.join("b").join("dup.txt"), b"same content").unwrap();
    std::fs::write(root.join("empty"), b"").unwrap();
    std::fs::write(root.join("exec.sh"), b"#!/bin/sh\necho hi\n").unwrap();
    std::fs::set_permissions(root.join("exec.sh"), std::fs::Permissions::from_mode(0o755)).unwrap();
    std::fs::create_dir_all(root.join("dossier")).unwrap();
    std::fs::write(
        root.join("dossier").join("\u{e9}\u{6f22}\u{5b57}.txt"),
        b"unicode",
    )
    .unwrap();
    let long = root
        .join("d".repeat(70))
        .join(format!("{}.txt", "e".repeat(70)));
    std::fs::create_dir_all(long.parent().unwrap()).unwrap();
    std::fs::write(&long, noise(3 * 1024 * 1024 + 7, 5)).unwrap();
    std::os::unix::fs::symlink("a.txt", root.join("link")).unwrap();
    std::os::unix::fs::symlink("../exec.sh", root.join("b").join("up")).unwrap();
    std::fs::write(root.join("block.bin"), noise(512, 6)).unwrap();
}

#[tokio::test]
async fn the_assembled_archive_is_the_same_tar_as_the_whole_tarball_1025() {
    let whole = rig_with(|_, _| {}).await;
    let split = rig_with(|_, _| {}).await;
    let tree_w = whole.dir.path().join("odd");
    odd_tree(&tree_w);
    let tree_s = split.dir.path().join("odd");
    odd_tree(&tree_s);
    let (mw, aw) = packed(&whole, &tree_w);
    let (ms, as_) = packed(&split, &tree_s);
    assert_eq!(mw.digest(), ms.digest());
    legacy_put(&whole, &mw, &aw).await;
    split.client().stage(&ms, &as_).await.unwrap();
    assert!(!blobs(&split)
        .join("luggage")
        .join(format!("{}.tar.zst", ms.digest()))
        .exists());
    let tw = start(&whole, "w", &mw.digest()).await;
    let ts = start(&split, "s", &ms.digest()).await;
    let (sw, lw, bw) = fetch(&whole, &tw).await;
    let (ss, ls, bs) = fetch(&split, &ts).await;
    assert_eq!((sw, ss), (200, 200));
    assert_eq!(lw, Some(bw.len() as u64));
    assert_eq!(ls, Some(bs.len() as u64));
    let tar_w = zstd::stream::decode_all(&bw[..]).unwrap();
    let tar_s = zstd::stream::decode_all(&bs[..]).unwrap();
    assert_eq!(tar_w.len(), tar_s.len());
    assert!(
        tar_w == tar_s,
        "the assembled tar differs from the whole tarball"
    );
    let out = split.dir.path().join("fetched.tar.zst");
    std::fs::write(&out, &bs).unwrap();
    let into = split.dir.path().join("into");
    unpack(
        &out,
        &ms,
        &ms.digest(),
        Some(&into),
        &LuggageLimits::default(),
    )
    .unwrap();
    assert_eq!(
        std::fs::read_link(into.join("link")).unwrap(),
        PathBuf::from("a.txt")
    );
    assert_eq!(
        std::fs::metadata(into.join("exec.sh"))
            .unwrap()
            .permissions()
            .mode()
            & 0o111,
        0o111
    );
    assert_eq!(std::fs::read(into.join("empty")).unwrap().len(), 0);
}

#[tokio::test]
async fn an_empty_luggage_stages_and_reaches_a_runner_1025() {
    let rig = rig_with(|_, _| {}).await;
    let tree = rig.dir.path().join("nothing");
    std::fs::create_dir_all(&tree).unwrap();
    std::os::unix::fs::symlink("nowhere-but-inside", tree.join("l")).ok();
    std::fs::remove_file(tree.join("l")).ok();
    let (m, a) = packed(&rig, &tree);
    rig.client().stage(&m, &a).await.unwrap();
    let t = start(&rig, "e", &m.digest()).await;
    let (s, l, b) = fetch(&rig, &t).await;
    assert_eq!(s, 200);
    assert_eq!(l, Some(b.len() as u64));
    let out = rig.dir.path().join("e.tar.zst");
    std::fs::write(&out, &b).unwrap();
    unpack(&out, &m, &m.digest(), None, &LuggageLimits::default()).unwrap();
}

#[tokio::test]
async fn bytes_that_do_not_hash_to_the_record_are_refused_and_nothing_stays_1025() {
    let rig = rig_with(|_, _| {}).await;
    let claimed = noise(2048, 1);
    let sent = noise(2048, 2);
    let frame = zstd::bulk::compress(&sent, 3).unwrap();
    let mut body = digest(&claimed).into_bytes();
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
    let status = answer.status();
    assert!(status.is_client_error());
    assert_eq!(objects(&rig), 0);
    assert_eq!(files_under(&blobs(&rig).join("staging")).len(), 0);
}

#[tokio::test]
async fn two_frames_under_one_record_are_refused_1025() {
    let rig = rig_with(|_, _| {}).await;
    let content = noise(2048, 3);
    let mut frame = zstd::bulk::compress(&content[..1024], 3).unwrap();
    frame.extend(zstd::bulk::compress(&content[1024..], 3).unwrap());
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
    assert!(answer.status().is_client_error());
    assert_eq!(objects(&rig), 0);
    assert_eq!(files_under(&blobs(&rig).join("staging")).len(), 0);
}

fn shared_tree(rig: &Rig, name: &str, unique: u64) -> PathBuf {
    let tree = rig.dir.path().join(name);
    std::fs::create_dir_all(&tree).unwrap();
    std::fs::write(tree.join("shared.bin"), noise(256 * 1024, 1)).unwrap();
    std::fs::write(tree.join("unique.bin"), noise(4096, 100 + unique)).unwrap();
    tree
}

#[tokio::test]
async fn a_whole_tarball_luggage_missing_its_tarball_frees_no_file_others_name_1025() {
    let rig = rig_with(|_, _| {}).await;
    let (m1, a1) = packed(&rig, &shared_tree(&rig, "old", 1));
    legacy_put(&rig, &m1, &a1).await;
    rig.clock.advance(5 * DAY_MS);
    let (m2, a2) = packed(&rig, &shared_tree(&rig, "new", 2));
    rig.client().stage(&m2, &a2).await.unwrap();
    std::fs::remove_file(
        blobs(&rig)
            .join("luggage")
            .join(format!("{}.tar.zst", m1.digest())),
    )
    .unwrap();
    rig.clock.advance(3 * DAY_MS);
    rig.tick().await;
    let t = start(&rig, "n", &m2.digest()).await;
    let (s, _, b) = fetch(&rig, &t).await;
    let out = rig.dir.path().join("n.tar.zst");
    std::fs::write(&out, &b).unwrap();
    let ok = s == 200 && unpack(&out, &m2, &m2.digest(), None, &LuggageLimits::default()).is_ok();
    assert!(
        ok,
        "the second luggage broke after the first (whole tarball, file gone) expired: status {s}"
    );
}

#[tokio::test]
async fn an_object_file_lost_under_its_row_is_sent_again_1025() {
    let rig = rig_with(|_, _| {}).await;
    let (m1, a1) = packed(&rig, &shared_tree(&rig, "one", 1));
    rig.client().stage(&m1, &a1).await.unwrap();
    let shared = files_under(&blobs(&rig).join("luggage").join("objects"))
        .into_iter()
        .max_by_key(|p| std::fs::metadata(p).unwrap().len())
        .unwrap();
    std::fs::remove_file(&shared).unwrap();
    let (m2, a2) = packed(&rig, &shared_tree(&rig, "two", 2));
    rig.client().stage(&m2, &a2).await.unwrap();
    let t = start(&rig, "two", &m2.digest()).await;
    let (s, _, _) = fetch(&rig, &t).await;
    assert_eq!(
        s, 200,
        "a luggage naming a lost object is committed and cannot be served"
    );
}

#[tokio::test]
async fn two_luggage_sharing_a_new_file_commit_at_once_and_a_running_one_keeps_it_1025() {
    let rig = rig_with(|_, _| {}).await;
    let (ma, aa) = packed(&rig, &shared_tree(&rig, "ca", 11));
    let (mb, ab) = packed(&rig, &shared_tree(&rig, "cb", 12));
    let (ca, cb) = (rig.client(), rig.client());
    let (ra, rb) = tokio::join!(ca.stage(&ma, &aa), cb.stage(&mb, &ab));
    ra.unwrap();
    rb.unwrap();
    assert_eq!(objects(&rig), 3);
    let running = start(&rig, "keep", &mb.digest()).await;
    rig.clock.advance(8 * DAY_MS);
    rig.tick().await;
    assert!(rig.coordinator.has_luggage(&mb.digest()).unwrap());
    assert!(!rig.coordinator.has_luggage(&ma.digest()).unwrap());
    assert_eq!(objects(&rig), 2);
    let again = start(&rig, "again", &mb.digest()).await;
    let (s, _, b) = fetch(&rig, &again).await;
    assert_eq!(s, 200);
    let out = rig.dir.path().join("keep.tar.zst");
    std::fs::write(&out, &b).unwrap();
    unpack(&out, &mb, &mb.digest(), None, &LuggageLimits::default()).unwrap();
}

async fn old_coordinator_proxy(upstream: String) -> String {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("http://{}", listener.local_addr().unwrap());
    tokio::spawn(async move {
        loop {
            let Ok((mut client, _)) = listener.accept().await else {
                return;
            };
            let upstream = upstream.clone();
            tokio::spawn(async move {
                let mut buf = Vec::new();
                let mut chunk = vec![0u8; 65536];
                let head_end = loop {
                    let n = client.read(&mut chunk).await.unwrap_or(0);
                    if n == 0 {
                        return;
                    }
                    buf.extend_from_slice(&chunk[..n]);
                    if let Some(i) = buf.windows(4).position(|w| w == b"\r\n\r\n") {
                        break i + 4;
                    }
                };
                let head = String::from_utf8_lossy(&buf[..head_end]).into_owned();
                let mut lines = head.split("\r\n");
                let first = lines.next().unwrap().to_string();
                let mut length = 0usize;
                let mut kept = Vec::new();
                for line in lines {
                    if line.is_empty() {
                        continue;
                    }
                    let lower = line.to_ascii_lowercase();
                    if let Some(v) = lower.strip_prefix("content-length:") {
                        length = v.trim().parse().unwrap();
                    }
                    if lower.starts_with("connection:") {
                        continue;
                    }
                    kept.push(line.to_string());
                }
                while buf.len() < head_end + length {
                    let n = client.read(&mut chunk).await.unwrap_or(0);
                    if n == 0 {
                        return;
                    }
                    buf.extend_from_slice(&chunk[..n]);
                }
                let mut parts = first.splitn(3, ' ');
                let (method, path, version) = (
                    parts.next().unwrap(),
                    parts.next().unwrap(),
                    parts.next().unwrap(),
                );
                let path = if (method == "POST" && path.starts_with("/v1/luggage/"))
                    || path == "/v1/luggage/objects"
                {
                    path.replacen("/v1/luggage/", "/v1/luggage-none/", 1)
                } else {
                    path.to_string()
                };
                let mut out = format!("{method} {path} {version}\r\n").into_bytes();
                for line in kept {
                    out.extend(line.as_bytes());
                    out.extend(b"\r\n");
                }
                out.extend(b"Connection: close\r\n\r\n");
                out.extend_from_slice(&buf[head_end..head_end + length]);
                let mut server = TcpStream::connect(&upstream).await.unwrap();
                server.write_all(&out).await.unwrap();
                let _ = tokio::io::copy(&mut server, &mut client).await;
                let _ = client.shutdown().await;
            });
        }
    });
    url
}

#[tokio::test]
async fn a_new_client_falls_back_to_the_whole_upload_against_an_old_coordinator_1025() {
    let rig = rig_with(|_, _| {}).await;
    let url = old_coordinator_proxy(rig.url.trim_start_matches("http://").to_string()).await;
    let mut config = busfactory_depot_core::config::DepotConfig::default();
    config.client.url = url;
    config.client.token_file = Some(rig.dir.path().join("state").join("client.token"));
    let client = busfactory_depot::client::HttpClient::connect(&config).unwrap();
    let (m, a) = packed(&rig, &shared_tree(&rig, "fb", 7));
    client.stage(&m, &a).await.unwrap();
    assert!(blobs(&rig)
        .join("luggage")
        .join(format!("{}.tar.zst", m.digest()))
        .exists());
    assert_eq!(objects(&rig), 0);
    let (m2, a2) = packed(&rig, &shared_tree(&rig, "fb2", 8));
    client.stage(&m2, &a2).await.unwrap();
    assert!(blobs(&rig)
        .join("luggage")
        .join(format!("{}.tar.zst", m2.digest()))
        .exists());
}

fn frame_record(content: &[u8]) -> Vec<u8> {
    let frame = zstd::bulk::compress(content, 3).unwrap();
    let mut record = digest(content).into_bytes();
    record.extend((frame.len() as u64).to_be_bytes());
    record.extend(frame);
    record
}

#[tokio::test]
async fn fifty_objects_in_one_request_cost_a_few_journal_commits_1025() {
    let rig = rig_with(|_, _| {}).await;
    let body: Vec<u8> = (0..50u64)
        .flat_map(|n| frame_record(&noise(2048, 500 + n)))
        .collect();
    let before = rig.coordinator.journal_commits();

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
    assert_eq!(objects(&rig), 50);
    let commits = rig.coordinator.journal_commits() - before;
    assert!(commits <= 3, "50 objects took {commits} journal commits");
}

#[tokio::test]
async fn a_luggage_of_four_hundred_files_is_committed_in_a_few_journal_commits_1025() {
    let rig = rig_with(|_, _| {}).await;
    let tree = rig.dir.path().join("many");
    std::fs::create_dir_all(&tree).unwrap();
    for n in 0..400u64 {
        std::fs::write(tree.join(format!("f{n}")), noise(300, n)).unwrap();
    }
    let (manifest, archive) = packed(&rig, &tree);
    let before = rig.coordinator.journal_commits();

    rig.client().stage(&manifest, &archive).await.unwrap();

    let commits = rig.coordinator.journal_commits() - before;
    assert!(commits <= 6, "400 files took {commits} journal commits");
}

#[tokio::test]
async fn an_object_being_sent_again_does_not_replace_the_file_a_runner_may_be_reading_1025() {
    let rig = rig_with(|_, _| {}).await;
    let content = noise(4096, 77);
    let object = blobs(&rig)
        .join("luggage")
        .join("objects")
        .join(&digest(&content)[..2])
        .join(format!("{}.zst", digest(&content)));
    let send = || async {
        let answer = rig
            .http
            .put(format!("{}/v1/luggage/objects", rig.url))
            .bearer_auth(token(&rig))
            .header("depot-protocol", "3")
            .body(frame_record(&content))
            .send()
            .await
            .unwrap();
        assert_eq!(answer.status(), 200);
    };
    let inode = |p: &Path| std::os::unix::fs::MetadataExt::ino(&std::fs::metadata(p).unwrap());

    send().await;
    let first = inode(&object);
    send().await;

    assert_eq!(
        inode(&object),
        first,
        "the stored file was swapped for the new upload"
    );
}
