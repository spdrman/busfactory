#![cfg(unix)]

mod stub;

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

use busfactory_depot_core::report::{PassengerManifest, ATTEMPT_ENV, URL_ENV};
use busfactory_depot_core::snapshot::{pack, PackOptions};
use busfactory_depot_core::{AttemptId, JobId};
use serde_json::Value;
use tempfile::TempDir;

const TOKEN: &str = "attempt-token-697";
const KILL_THE_RUNNER: &str = "kill -9 $PPID; sleep 5";
const LEAVE_TRACES: &str = "mkdir -p \"$CARGO_TARGET_DIR/debug/incremental/crate-x\" \"$CARGO_TARGET_DIR/x86/debug/incremental\"; echo i > \"$CARGO_TARGET_DIR/debug/incremental/crate-x/f\"; echo l > \"$CARGO_TARGET_DIR/debug/.cargo-lock\"; echo built > \"$CARGO_TARGET_DIR/debug/artifact\"";

#[derive(Clone, Copy)]
struct Knobs {
    image: &'static str,
    generation: u32,
    dirty: bool,
    strikes: u32,
    reset: bool,
}

const PLAIN: Knobs = Knobs {
    image: "image-a",
    generation: 1,
    dirty: false,
    strikes: 0,
    reset: false,
};

struct Ended {
    code: Option<i32>,
    attempt: String,
    keep: Value,
}

struct Volume {
    root: TempDir,
    files: TempDir,
}

impl Volume {
    fn new() -> Self {
        let files = tempfile::tempdir().unwrap();
        std::fs::write(files.path().join("a"), "1").unwrap();
        Self {
            root: tempfile::tempdir().unwrap(),
            files,
        }
    }

    fn work(&self) -> PathBuf {
        self.root.path().join("work")
    }

    fn marker(&self) -> Value {
        let text = std::fs::read_to_string(self.work().join(".depot/state.json")).unwrap();
        serde_json::from_str(&text).unwrap()
    }

    fn run(&self, command: &str, knobs: Knobs) -> Ended {
        let stub = stub::serve("127.0.0.1:0", None);
        std::fs::write(self.root.path().join("token"), format!("{TOKEN}\n")).unwrap();
        let archive_dir = tempfile::tempdir().unwrap();
        let archive = archive_dir.path().join("a.tar.zst");
        let packed = pack(
            self.files.path(),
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
        let mut command = Command::new(env!("CARGO_BIN_EXE_depot-runner"));
        command
            .env(URL_ENV, format!("http://{}", stub.address))
            .env(ATTEMPT_ENV, &id)
            .env("DEPOT_TOKEN_FILE", self.root.path().join("token"))
            .env("DEPOT_CA_FILE", self.root.path().join("ca"))
            .env("DEPOT_WORK_DIR", self.work())
            .env("DEPOT_KEEP_WORK", "1")
            .env("DEPOT_KEEP_KEY", "depot-keep-test")
            .env("DEPOT_KEEP_IMAGE", knobs.image)
            .env("DEPOT_KEEP_GENERATION", knobs.generation.to_string())
            .env(
                "DEPOT_MEMORY_EVENTS",
                self.root.path().join("memory.events"),
            )
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        if knobs.dirty {
            command.env("DEPOT_KEEP_DIRTY", "1");
            command.env("DEPOT_KEEP_STRIKES", knobs.strikes.to_string());
        }
        if knobs.reset {
            command.env("DEPOT_KEEP_RESET", "1");
        }
        let out = command.output().unwrap();
        let keep = stub.attempts.lock().unwrap()[&id]
            .reports
            .first()
            .map(|r| serde_json::to_value(r).unwrap()["keep"].clone())
            .unwrap_or(Value::Null);
        Ended {
            code: out.status.code(),
            attempt: id,
            keep,
        }
    }

    fn target(&self, path: &str) -> PathBuf {
        self.work().join("target").join(path)
    }
}

fn start_of(ended: &Ended) -> &str {
    ended.keep["start"].as_str().unwrap_or("none")
}

fn exists(path: &Path) -> bool {
    path.exists()
}

#[test]
fn a_run_that_ends_with_the_runner_alive_leaves_a_clean_marker_even_when_the_command_fails_697() {
    let volume = Volume::new();
    let ended = volume.run("exit 3", PLAIN);
    assert_eq!(ended.code, Some(3));
    let marker = volume.marker();
    assert_eq!(marker["state"], "clean");
    assert_eq!(marker["generation"], 1);
    assert_eq!(marker["image"], "image-a");
    assert_eq!(marker["key"], "depot-keep-test");
    assert_eq!(marker["attempt"], ended.attempt.as_str());
}

#[test]
fn the_first_start_is_cold_and_the_next_one_warm_697() {
    let volume = Volume::new();
    assert_eq!(start_of(&volume.run("true", PLAIN)), "cold");
    assert_eq!(start_of(&volume.run("true", PLAIN)), "warm");
}

#[test]
fn a_runner_killed_mid_run_leaves_busy_and_the_next_run_drops_incremental_state_and_lock_files_697()
{
    let volume = Volume::new();
    volume.run(&format!("{LEAVE_TRACES}; {KILL_THE_RUNNER}"), PLAIN);
    assert_eq!(volume.marker()["state"], "busy");
    let next = volume.run("true", PLAIN);
    assert_eq!(start_of(&next), "repaired");
    assert!(!exists(&volume.target("debug/incremental")));
    assert!(!exists(&volume.target("x86/debug/incremental")));
    assert!(!exists(&volume.target("debug/.cargo-lock")));
    assert!(exists(&volume.target("debug/artifact")));
    assert_eq!(volume.marker()["state"], "clean");
}

#[test]
fn two_dirty_starts_in_a_row_wipe_the_target_and_bump_the_generation_697() {
    let volume = Volume::new();
    volume.run(&format!("{LEAVE_TRACES}; {KILL_THE_RUNNER}"), PLAIN);
    volume.run(KILL_THE_RUNNER, PLAIN);
    assert!(exists(&volume.target("debug/artifact")));
    let third = volume.run("true", PLAIN);
    assert_eq!(start_of(&third), "wiped");
    assert!(!exists(&volume.target("debug/artifact")));
    assert_eq!(third.keep["generation"], 2);
    assert_eq!(volume.marker()["generation"], 2);
}

#[test]
fn a_dirty_hint_from_the_journal_repairs_the_first_time_and_wipes_the_second_697() {
    let volume = Volume::new();
    volume.run(LEAVE_TRACES, PLAIN);
    let hinted = Knobs {
        dirty: true,
        strikes: 1,
        ..PLAIN
    };
    assert_eq!(start_of(&volume.run("true", hinted)), "repaired");
    assert!(!exists(&volume.target("debug/incremental")));
    assert!(exists(&volume.target("debug/artifact")));
    let again = Knobs {
        strikes: 2,
        ..hinted
    };
    assert_eq!(start_of(&volume.run("true", again)), "wiped");
    assert!(!exists(&volume.target("debug/artifact")));
}

#[test]
fn a_different_image_wipes_the_target_697() {
    let volume = Volume::new();
    volume.run(LEAVE_TRACES, PLAIN);
    let other = Knobs {
        image: "image-b",
        ..PLAIN
    };
    let ended = volume.run("true", other);
    assert_eq!(start_of(&ended), "wiped");
    assert!(!exists(&volume.target("debug/artifact")));
    assert_eq!(volume.marker()["image"], "image-b");
    assert_eq!(volume.marker()["generation"], 2);
}

#[test]
fn a_reset_wipes_the_target_even_when_the_volume_is_clean_697() {
    let volume = Volume::new();
    volume.run(LEAVE_TRACES, PLAIN);
    let ended = volume.run(
        "true",
        Knobs {
            reset: true,
            ..PLAIN
        },
    );
    assert_eq!(start_of(&ended), "wiped");
    assert!(!exists(&volume.target("debug/artifact")));
    assert!(exists(&volume.work().join("src/a")));
}

#[test]
fn the_report_carries_the_size_of_the_volume_697() {
    let volume = Volume::new();
    let ended = volume.run("head -c 4096 /dev/zero > \"$CARGO_TARGET_DIR/blob\"", PLAIN);
    assert!(
        ended.keep["bytes"].as_u64().unwrap() >= 4096,
        "{}",
        ended.keep
    );
}
