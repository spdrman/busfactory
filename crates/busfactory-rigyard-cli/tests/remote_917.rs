mod common;

use std::fs;
use std::path::PathBuf;
use std::process::{Output, Stdio};
use std::thread::sleep;
use std::time::{Duration, Instant};

use common::*;
use serde_json::{json, Value};
use sha2::{Digest, Sha256};

struct Far {
    rig: Rig,
    far: PathBuf,
}

impl Far {
    fn new(mode: &str) -> Far {
        let rig = Rig::new();
        let simulator = rigyard().with_file_name("examples").join("sim_offrig");
        let wrapper = rigyard().with_file_name("rigyard-wrap");
        assert!(
            simulator.is_file(),
            "{} is missing: run cargo build --examples -p busfactory-rigyard-cli first",
            simulator.display()
        );
        assert!(
            wrapper.is_file(),
            "{} is missing: run cargo build -p busfactory-rigyard-offrig first",
            wrapper.display()
        );
        let far = rig.dir("far");
        fs::create_dir_all(&far).unwrap();
        let offrig = rig.dir("bin").join("offrig");
        fs::copy(&simulator, &offrig).unwrap();
        let table = match mode {
            "up" => format!("rig-a {}\n", far.display()),
            "lossy" => format!("rig-a {} lossy\n", far.display()),
            _ => "rig-a down\n".to_owned(),
        };
        fs::write(rig.dir("bin").join("rigs"), table).unwrap();
        let sha256: String = Sha256::digest(fs::read(&offrig).unwrap())
            .iter()
            .map(|byte| format!("{byte:02x}"))
            .collect();
        fs::create_dir_all(rig.dir("state")).unwrap();
        fs::write(
            rig.dir("state").join("rigs.json"),
            json!({
                "offrig": offrig,
                "version": "0.11.3",
                "sha256": sha256,
                "wrapper": wrapper,
                "allow_paths": ["**"],
                "rigs": [{
                    "name": "rig-a",
                    "machine_id": "machine-a",
                    "cpus": 4.0,
                    "memory_bytes": 8u64 << 30,
                    "slots": 1
                }]
            })
            .to_string(),
        )
        .unwrap();
        Far { rig, far }
    }

    fn put(&self, path: &str, text: &str) {
        let full = self.rig.dir("work").join(path);
        fs::create_dir_all(full.parent().unwrap()).unwrap();
        fs::write(full, text).unwrap();
    }

    fn read(&self, path: &str) -> String {
        fs::read_to_string(self.rig.dir("work").join(path)).unwrap_or_default()
    }

    fn sandbox(&self) -> PathBuf {
        let mut found: Vec<PathBuf> = fs::read_dir(self.far.join("sandbox"))
            .map(|list| list.flatten().map(|item| item.path()).collect())
            .unwrap_or_default();
        assert_eq!(found.len(), 1, "{found:?}");
        found.remove(0)
    }

    fn run(&self, argv: &[&str]) -> Output {
        let mut args = vec!["run", "--host", "rig-a", "--"];
        args.extend_from_slice(argv);
        let mut child = self
            .rig
            .command(&args)
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .unwrap();
        let give_up = Instant::now() + Duration::from_secs(30);
        while child.try_wait().unwrap().is_none() {
            if Instant::now() > give_up {
                let _ = child.kill();
                panic!("rigyard run did not end in 30 seconds");
            }
            sleep(Duration::from_millis(25));
        }
        child.wait_with_output().unwrap()
    }

    fn latest(&self) -> Value {
        self.rig.json(&["list"])[0].clone()
    }
}

#[test]
fn a_job_sent_to_a_host_stages_the_tree_runs_there_and_writes_back_by_digest_917() {
    let far = Far::new("up");
    far.put("a.txt", "AAAA\n");
    far.put("b.txt", "untouched\n");
    far.put(".env", "TOKEN=left-at-home\n");
    let out = far.run(&[
        "sh",
        "-c",
        "cat a.txt; printf made > out.txt; printf CHANGED > b.txt",
    ]);
    assert_eq!(code_of(&out), 0, "{}", dump(&out));
    assert!(
        String::from_utf8_lossy(&out.stdout).contains("AAAA"),
        "{}",
        dump(&out)
    );
    assert_eq!(far.read("out.txt"), "made");
    assert_eq!(far.read("b.txt"), "CHANGED");
    assert_eq!(far.read("a.txt"), "AAAA\n");
    assert_eq!(far.read(".env"), "TOKEN=left-at-home\n");
    let sandbox = far.sandbox();
    assert_eq!(fs::read_to_string(sandbox.join("out.txt")).unwrap(), "made");
    assert!(
        !sandbox.join(".env").exists(),
        "the deny listed file reached the rig"
    );
    let job = far.latest();
    assert_eq!(job["state"], "succeeded", "{job}");
    assert_eq!(job["host"], "rig-a", "{job}");
    let hosts = far.rig.ok(&["hosts"]);
    assert!(
        hosts.contains("rig-a") && hosts.contains("0 of 1 slots in use"),
        "{hosts}"
    );
}

#[test]
fn a_same_size_edit_of_a_staged_file_is_not_lost_917() {
    let far = Far::new("up");
    far.put("a.txt", "AAAA\n");
    far.put("b.txt", "untouched\n");
    let out = far.run(&["sh", "-c", "printf 'BBBB\\n' > a.txt"]);
    assert_eq!(code_of(&out), 0, "{}", dump(&out));
    assert_eq!(
        fs::read_to_string(far.sandbox().join("a.txt")).unwrap(),
        "BBBB\n"
    );
    assert_eq!(far.read("a.txt"), "BBBB\n", "{}", dump(&out));
    assert_eq!(far.read("b.txt"), "untouched\n");
}

#[test]
fn an_edit_the_worker_never_delivers_is_named_and_not_reported_as_success_917() {
    let far = Far::new("lossy");
    far.put("a.txt", "AAAA\n");
    let out = far.run(&["sh", "-c", "printf 'BBBB\\n' > a.txt; printf 'X' > new.txt"]);
    assert_eq!(code_of(&out), 227, "{}", dump(&out));
    let said = String::from_utf8_lossy(&out.stderr);
    assert!(said.contains("a.txt"), "{}", dump(&out));
    assert_eq!(far.read("a.txt"), "AAAA\n");
    assert_eq!(
        far.read("new.txt"),
        "",
        "nothing is applied when the set is incomplete"
    );
    let job = far.latest();
    assert_eq!(job["state"], "unknown", "{job}");
    let id = job["job_id"].as_str().unwrap().to_owned();
    assert_eq!(code_of(&far.rig.run(&["wait", &id])), 227);
    assert_eq!(far.rig.json(&["report"])["held"], 1);
    assert!(far.rig.ok(&["hosts"]).contains("0 of 1 slots in use"));
    let again = far.run(&["sh", "-c", "printf 'CCCC\\n' > a.txt"]);
    assert_eq!(code_of(&again), 227, "{}", dump(&again));
    assert_eq!(far.rig.json(&["report"])["held"], 2);
    let failing = far.run(&["sh", "-c", "printf 'DDDD\\n' > a.txt; exit 7"]);
    assert_eq!(code_of(&failing), 227, "{}", dump(&failing));
    assert_eq!(far.rig.json(&["report"])["held"], 3);
}

#[test]
fn a_user_file_named_like_the_old_listing_is_left_alone_917() {
    let far = Far::new("up");
    far.put("a.txt", "AAAA\n");
    far.put(".rigyard-outputs.sha256", "mine\n");
    let out = far.run(&["sh", "-c", "printf 'BBBB\\n' > a.txt"]);
    assert_eq!(code_of(&out), 0, "{}", dump(&out));
    assert_eq!(far.read("a.txt"), "BBBB\n");
    assert_eq!(far.read(".rigyard-outputs.sha256"), "mine\n");
    let mut names: Vec<String> = fs::read_dir(far.rig.dir("work"))
        .unwrap()
        .map(|item| item.unwrap().file_name().into_string().unwrap())
        .collect();
    names.sort();
    assert_eq!(names, [".rigyard-outputs.sha256", "a.txt"]);
}

#[test]
fn exit_225_says_a_run_that_never_started_is_a_known_non_run_917() {
    let row = busfactory_rigyard_cli::exit::TABLE
        .iter()
        .find(|row| row.0 == 225)
        .unwrap();
    assert!(row.2.contains("never started"), "{}", row.2);
    assert!(!row.2.contains("may be unknown"), "{}", row.2);
}

#[test]
fn a_failing_command_still_brings_its_files_back_and_keeps_its_exit_code_917() {
    let far = Far::new("up");
    far.put("a.txt", "AAAA\n");
    let out = far.run(&["sh", "-c", "printf kept > fail.txt; exit 7"]);
    assert_eq!(code_of(&out), 7, "{}", dump(&out));
    assert_eq!(far.read("fail.txt"), "kept");
    let job = far.latest();
    assert_eq!(job["state"], "command_failed", "{job}");
    assert_eq!(job["exit_code"], 7, "{job}");
}

#[test]
fn a_far_end_that_is_down_is_a_recorded_outcome_and_frees_the_slot_917() {
    let far = Far::new("down");
    far.put("a.txt", "AAAA\n");
    for _ in 0..2 {
        let started = Instant::now();
        let out = far.run(&["echo", "never"]);
        assert_eq!(code_of(&out), 225, "{}", dump(&out));
        assert!(started.elapsed() < Duration::from_secs(60));
        let said = String::from_utf8_lossy(&out.stderr);
        assert!(said.contains("daemon_unreachable"), "{}", dump(&out));
        assert!(said.contains("never started"), "{}", dump(&out));
    }
    let jobs = far.rig.json(&["list"]);
    let states: Vec<&Value> = jobs
        .as_array()
        .unwrap()
        .iter()
        .map(|job| &job["state"])
        .collect();
    assert_eq!(states, ["rejected", "rejected"], "{jobs}");
    assert!(far.rig.ok(&["hosts"]).contains("0 of 1 slots in use"));
    assert_eq!(far.read("a.txt"), "AAAA\n");
}

#[cfg(feature = "client-only")]
#[test]
fn a_client_only_build_sends_to_a_listed_rig_and_refuses_every_run_on_this_machine_916() {
    let far = Far::new("up");
    far.put("a.txt", "AAAA\n");
    let out = far.run(&["sh", "-c", "printf made > out.txt"]);
    assert_eq!(code_of(&out), 0, "{}", dump(&out));
    assert_eq!(far.read("out.txt"), "made");
    assert_eq!(far.latest()["host"], "rig-a");
    for args in [
        vec!["run", "--", "sh", "-c", "touch ran"],
        vec!["run", "--host", "rig-b", "--", "sh", "-c", "touch ran"],
        vec!["run", "--host", "local", "--", "sh", "-c", "touch ran"],
        vec!["submit", "--host", "rig-a", "--", "sh", "-c", "touch ran"],
    ] {
        let out = far.rig.run(&args);
        assert_eq!(code_of(&out), 222, "{args:?}: {}", dump(&out));
        let said = String::from_utf8_lossy(&out.stderr);
        assert!(
            said.contains("client-only") && said.contains("--host"),
            "{args:?}: {}",
            dump(&out)
        );
        assert_eq!(
            said.trim_end().lines().count(),
            1,
            "{args:?}: {}",
            dump(&out)
        );
    }
    assert!(!far.rig.dir("work").join("ran").exists());
    assert_eq!(far.rig.json(&["list"]).as_array().unwrap().len(), 1);
}
