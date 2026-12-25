#![cfg(unix)]

mod stub;

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

use busfactory_depot_core::report::{PassengerManifest, ATTEMPT_ENV, URL_ENV};
use busfactory_depot_core::snapshot::{pack, PackOptions};
use busfactory_depot_core::{AttemptId, JobId};
use tempfile::TempDir;

const TOKEN: &str = "attempt-token-697";

struct Volume {
    root: TempDir,
}

impl Volume {
    fn new() -> Self {
        Self {
            root: tempfile::tempdir().unwrap(),
        }
    }

    fn work(&self) -> PathBuf {
        self.root.path().join("work")
    }

    fn out(&self) -> PathBuf {
        self.root.path().join("out")
    }

    fn run(&self, tree: &Path, command: &str) -> String {
        let stub = stub::serve("127.0.0.1:0", None);
        std::fs::create_dir_all(self.out()).unwrap();
        std::fs::write(self.root.path().join("token"), format!("{TOKEN}\n")).unwrap();
        let archive_dir = tempfile::tempdir().unwrap();
        let archive = archive_dir.path().join("a.tar.zst");
        let packed = pack(
            tree,
            &archive,
            &PackOptions {
                exclude: &[],
                limits: Default::default(),
                progress: None,
            },
        )
        .unwrap();
        let attempt_id = AttemptId::new();
        let id = attempt_id.to_string();
        let manifest = PassengerManifest {
            job_id: JobId::new(),
            attempt_id,
            argv: vec!["sh".into(), "-c".into(), command.into()],
            cwd: ".".into(),
            env: BTreeMap::new(),
            snapshot: Some(packed.manifest.digest()),
            extra_snapshots: BTreeMap::new(),
            execution_timeout_seconds: 60,
            artifacts: Vec::new(),
            max_log_bytes: 1 << 20,
            max_artifact_bytes: 1 << 20,
            report_retry_seconds: 1,
            max_memory_stall_seconds: None,
        };
        stub.attempts.lock().unwrap().insert(
            id.clone(),
            stub::Attempt {
                token: TOKEN.into(),
                manifest: Some(manifest),
                snapshot: Some((packed.manifest, std::fs::read(&archive).unwrap())),
                ..Default::default()
            },
        );
        let out = Command::new(env!("CARGO_BIN_EXE_depot-runner"))
            .env(URL_ENV, format!("http://{}", stub.address))
            .env(ATTEMPT_ENV, &id)
            .env("DEPOT_TOKEN_FILE", self.root.path().join("token"))
            .env("DEPOT_CA_FILE", self.root.path().join("ca"))
            .env("DEPOT_WORK_DIR", self.work())
            .env("DEPOT_KEEP_WORK", "1")
            .env(
                "DEPOT_MEMORY_EVENTS",
                self.root.path().join("memory.events"),
            )
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .output()
            .unwrap();
        assert_eq!(
            out.status.code(),
            Some(0),
            "{}",
            String::from_utf8_lossy(&out.stderr)
        );
        id
    }
}

fn tree(files: &[(&str, &str)]) -> TempDir {
    let dir = tempfile::tempdir().unwrap();
    for (name, body) in files {
        let path = dir.path().join(name);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, body).unwrap();
    }
    dir
}

fn mtime(path: &Path) -> std::time::SystemTime {
    std::fs::metadata(path).unwrap().modified().unwrap()
}

fn pause() {
    std::thread::sleep(std::time::Duration::from_millis(50));
}

#[test]
fn source_and_target_are_at_the_same_paths_on_every_run_697() {
    let volume = Volume::new();
    let files = tree(&[("a", "1")]);
    let note = format!(
        "echo \"$PWD $CARGO_TARGET_DIR\" >> {}/seen",
        volume.out().display()
    );
    volume.run(files.path(), &note);
    volume.run(files.path(), &note);
    let seen = std::fs::read_to_string(volume.out().join("seen")).unwrap();
    let lines: Vec<&str> = seen.lines().collect();
    assert_eq!(lines.len(), 2);
    assert_eq!(lines[0], lines[1]);
    let want = format!(
        "{} {}",
        volume.work().join("src").display(),
        volume.work().join("target").display()
    );
    assert_eq!(lines[0], want);
}

#[test]
fn a_file_in_target_survives_the_next_run_697() {
    let volume = Volume::new();
    let files = tree(&[("a", "1")]);
    volume.run(
        files.path(),
        "mkdir -p \"$CARGO_TARGET_DIR/debug\" && echo built > \"$CARGO_TARGET_DIR/debug/x\"",
    );
    volume.run(files.path(), "true");
    assert_eq!(
        std::fs::read_to_string(volume.work().join("target/debug/x")).unwrap(),
        "built\n"
    );
}

#[test]
fn an_unchanged_source_file_keeps_its_mtime_and_the_rest_follows_the_snapshot_697() {
    let volume = Volume::new();
    let files = tree(&[("keep", "same"), ("edit", "old"), ("drop", "gone soon")]);
    volume.run(files.path(), "true");
    let before = mtime(&volume.work().join("src/keep"));
    pause();
    std::fs::write(files.path().join("edit"), "new").unwrap();
    std::fs::remove_file(files.path().join("drop")).unwrap();
    std::fs::write(files.path().join("added"), "fresh").unwrap();
    volume.run(files.path(), "true");
    let src = volume.work().join("src");
    assert_eq!(mtime(&src.join("keep")), before);
    assert_eq!(std::fs::read_to_string(src.join("edit")).unwrap(), "new");
    assert!(!src.join("drop").exists());
    assert_eq!(std::fs::read_to_string(src.join("added")).unwrap(), "fresh");
}

#[test]
fn a_file_the_job_made_in_src_is_gone_on_the_next_run_and_an_edited_one_is_restored_697() {
    let volume = Volume::new();
    let files = tree(&[("a", "original"), ("sub/b", "deep")]);
    volume.run(
        files.path(),
        "echo generated > made.rs; echo changed > a; mkdir -p sub/more; echo x > sub/more/c",
    );
    volume.run(files.path(), "true");
    let src = volume.work().join("src");
    assert!(!src.join("made.rs").exists());
    assert!(!src.join("sub/more/c").exists());
    assert_eq!(std::fs::read_to_string(src.join("a")).unwrap(), "original");
    assert_eq!(std::fs::read_to_string(src.join("sub/b")).unwrap(), "deep");
}

#[test]
fn an_edit_that_keeps_the_size_and_the_mtime_is_restored_697() {
    let volume = Volume::new();
    let files = tree(&[("a", "original"), ("b", "untouched")]);
    volume.run(files.path(), "true");
    let b_before = mtime(&volume.work().join("src/b"));
    volume.run(
        files.path(),
        "cp -p a ref && echo changed > a && touch -r ref a && rm ref",
    );
    volume.run(files.path(), "true");
    let src = volume.work().join("src");
    assert_eq!(std::fs::read_to_string(src.join("a")).unwrap(), "original");
    assert!(!src.join("ref").exists());
    assert_eq!(mtime(&src.join("b")), b_before);
}

#[test]
fn a_lost_manifest_rebuilds_src_and_keeps_target_697() {
    let volume = Volume::new();
    let files = tree(&[("a", "1")]);
    volume.run(
        files.path(),
        "echo made > made.rs; mkdir -p \"$CARGO_TARGET_DIR\"; echo built > \"$CARGO_TARGET_DIR/x\"",
    );
    std::fs::remove_file(volume.work().join(".depot/manifest.json")).unwrap();
    volume.run(files.path(), "true");
    assert!(!volume.work().join("src/made.rs").exists());
    assert_eq!(
        std::fs::read_to_string(volume.work().join("src/a")).unwrap(),
        "1"
    );
    assert_eq!(
        std::fs::read_to_string(volume.work().join("target/x")).unwrap(),
        "built\n"
    );
}

#[test]
fn the_attempt_scratch_goes_but_src_target_and_the_manifest_stay_697() {
    let volume = Volume::new();
    let files = tree(&[("a", "1")]);
    std::fs::create_dir_all(volume.work().join("stale-attempt/tmp")).unwrap();
    let id = volume.run(files.path(), "true");
    let work = volume.work();
    assert!(!work.join(&id).exists());
    assert!(!work.join("stale-attempt").exists());
    assert!(work.join("src/a").exists());
    assert!(work.join(".depot/manifest.json").exists());
}
