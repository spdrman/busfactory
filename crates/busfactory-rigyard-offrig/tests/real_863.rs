mod lab863;

use std::collections::BTreeSet;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, OnceLock};
use std::thread::{self, JoinHandle};
use std::time::Duration;

use busfactory_rigyard_journal::schema::OutcomeClass;
use busfactory_rigyard_offrig::dispatch::{clean_env, Pin, Unsupported};
use lab863::*;
use tempfile::TempDir;

const VERSION: &str = "0.11.3";

static SERIAL: Mutex<()> = Mutex::new(());
static HOME: OnceLock<TempDir> = OnceLock::new();

fn given(name: &str) -> Option<PathBuf> {
    match std::env::var_os(name) {
        Some(path) => Some(PathBuf::from(path)),
        None => {
            assert!(
                std::env::var_os("RIGYARD_REQUIRE_REAL").is_none(),
                "{name} has to be set"
            );
            eprintln!("UNPROVEN {name} was not given");
            None
        }
    }
}

fn sha_of(path: &Path) -> String {
    sha256_hex(&fs::read(path).unwrap())
}

fn client_home() {
    HOME.get_or_init(|| {
        let home = tempfile::tempdir().unwrap();
        let config = home.path().join(".config");
        fs::create_dir_all(config.join("offrig")).unwrap();
        fs::write(
            config.join("offrig/config.toml"),
            "[rigs.ry11-down]\nprovider = \"local\"\nsocket = \"/nonexistent/ry11.sock\"\n",
        )
        .unwrap();
        for name in [
            "XDG_CONFIG_HOME",
            "XDG_DATA_HOME",
            "XDG_CACHE_HOME",
            "XDG_RUNTIME_DIR",
            "DOCKER_HOST",
        ] {
            std::env::remove_var(name);
        }
        std::env::set_var("HOME", home.path());
        home
    });
}

fn git_root(root: &Path) {
    for args in [
        vec!["init", "--quiet", "."],
        vec!["config", "user.email", "ry11@example.invalid"],
        vec!["config", "user.name", "ry11"],
        vec!["commit", "--quiet", "--allow-empty", "-m", "start"],
    ] {
        let status = Command::new("git")
            .current_dir(root)
            .args(&args)
            .stdout(Stdio::null())
            .status()
            .unwrap();
        assert!(status.success(), "git {args:?}");
    }
}

struct Spy {
    stop: Arc<AtomicBool>,
    handle: JoinHandle<BTreeSet<String>>,
}

fn spy(token: &'static str) -> Spy {
    let stop = Arc::new(AtomicBool::new(false));
    let flag = Arc::clone(&stop);
    let handle = thread::spawn(move || {
        let mut seen = BTreeSet::new();
        while !flag.load(Ordering::SeqCst) {
            for line in cmdlines() {
                if line.contains(token)
                    && !line.contains("offrig")
                    && !line.contains("rigyard-wrap")
                {
                    seen.insert(line);
                }
            }
            thread::sleep(Duration::from_millis(10));
        }
        seen
    });
    Spy { stop, handle }
}

impl Spy {
    fn stop(self) -> BTreeSet<String> {
        self.stop.store(true, Ordering::SeqCst);
        self.handle.join().unwrap()
    }
}

fn run_real(
    rig: &str,
    n: u128,
    token: &'static str,
    client: &Path,
) -> (Lab, uuid::Uuid, i32, usize) {
    client_home();
    let mut lab = Lab::new(&[(rig, Mode::Absent, "m1")], 2);
    git_root(&lab.root);
    lab.adapter.offrig = client.to_path_buf();
    lab.adapter.pin = Pin {
        version: VERSION.into(),
        sha256: sha_of(client),
    };
    let marker = lab.dir.join("ran-on-the-client");
    let script = format!("touch {}; sleep 600 # {token}", marker.display());
    let job = lab.job(n, rig, &["sh", "-c", &script]);
    let admitted = lab.admit(&job);
    let attempt = uid(n * 100);
    let watcher = spy(token);
    let code = lab.run(&admitted, attempt);
    thread::sleep(Duration::from_millis(300));
    let seen = watcher.stop().len();
    assert!(!marker.exists(), "the command ran on the client");
    (lab, attempt, code, seen)
}

#[test]
fn the_real_client_given_a_rig_that_is_not_configured_ends_rejected_and_runs_nothing_863() {
    let Some(client) = given("RIGYARD_REAL_OFFRIG") else {
        return;
    };
    let _one = SERIAL.lock().unwrap_or_else(|e| e.into_inner());
    let (lab, attempt, code, seen) = run_real("ry11-removed", 21, "TOKEN-REAL-GONE", &client);
    let events = fs::read_to_string(
        lab.dir
            .join("work")
            .join(attempt.to_string())
            .join("events.ndjson"),
    )
    .unwrap_or_default();
    println!(
        "REAL|rig-removed|client_sha={}|wrapper_exit={code}|command_processes={seen}|events={}",
        sha_of(&client),
        events.trim()
    );
    assert_eq!(code, 10);
    let outcome = &lab.receipts(attempt)[0].outcome;
    assert_eq!(outcome.class, OutcomeClass::Rejected);
    assert_eq!(outcome.error_code.as_deref(), Some("config_error"));
    assert_eq!(seen, 0);
    assert!(!lab.adapter.store.journal.attempt(attempt).unwrap().held);
}

#[test]
fn the_real_client_given_a_rig_whose_engine_is_unreachable_ends_rejected_and_runs_nothing_863() {
    let Some(client) = given("RIGYARD_REAL_OFFRIG") else {
        return;
    };
    let _one = SERIAL.lock().unwrap_or_else(|e| e.into_inner());
    let (lab, attempt, code, seen) = run_real("ry11-down", 22, "TOKEN-REAL-DOWN", &client);
    let events = fs::read_to_string(
        lab.dir
            .join("work")
            .join(attempt.to_string())
            .join("events.ndjson"),
    )
    .unwrap_or_default();
    println!(
        "REAL|rig-unreachable|client_sha={}|wrapper_exit={code}|command_processes={seen}|events={}",
        sha_of(&client),
        events.trim()
    );
    assert_eq!(code, 10);
    let outcome = &lab.receipts(attempt)[0].outcome;
    assert_eq!(outcome.class, OutcomeClass::Rejected);
    assert_eq!(outcome.error_code.as_deref(), Some("daemon_unreachable"));
    assert_eq!(seen, 0);
    assert!(!lab.adapter.store.journal.attempt(attempt).unwrap().held);
}

#[test]
fn the_spy_sees_a_command_that_runs_on_the_client_863() {
    let _one = SERIAL.lock().unwrap_or_else(|e| e.into_inner());
    let watcher = spy("TOKEN-REAL-CONTROL");
    let mut child = Command::new("sh")
        .args(["-c", "sleep 1 # TOKEN-REAL-CONTROL"])
        .spawn()
        .unwrap();
    child.wait().unwrap();
    let seen = watcher.stop().len();
    println!("REAL|spy-control|command_processes={seen}");
    assert!(seen >= 1, "the spy never saw a local command");
}

#[test]
fn the_real_release_binary_is_accepted_only_with_its_own_checksum_and_version_863() {
    let Some(release) = given("RIGYARD_REAL_OFFRIG_RELEASE") else {
        return;
    };
    let _one = SERIAL.lock().unwrap_or_else(|e| e.into_inner());
    let sha = sha_of(&release);
    println!("REAL|release-pin|sha256={sha}|version={VERSION}");
    let pin = |version: &str, sha256: &str| Pin {
        version: version.into(),
        sha256: sha256.into(),
    };
    assert_eq!(pin(VERSION, &sha).verify(&release), Ok(()));
    assert_eq!(
        pin("0.11.4", &sha).verify(&release),
        Err(Unsupported::VersionMismatch)
    );
    let other = format!("{}0", &sha[..sha.len() - 1]);
    assert_eq!(
        pin(VERSION, &other).verify(&release),
        Err(Unsupported::PinMismatch)
    );
    assert_eq!(
        pin(VERSION, &sha).verify(&release.with_extension("missing")),
        Err(Unsupported::BinaryMissing)
    );
}

#[test]
fn the_real_release_binary_reports_telemetry_off_under_the_clean_environment_863() {
    let Some(release) = given("RIGYARD_REAL_OFFRIG_RELEASE") else {
        return;
    };
    let _one = SERIAL.lock().unwrap_or_else(|e| e.into_inner());
    client_home();
    let shown = |env: Vec<(String, String)>| {
        let out = Command::new(&release)
            .args(["telemetry", "status"])
            .env_clear()
            .envs(env)
            .stdin(Stdio::null())
            .output()
            .unwrap();
        String::from_utf8_lossy(&out.stdout).into_owned()
    };
    let adapter = shown(clean_env());
    println!("REAL|release-telemetry|{}", adapter.replace('\n', " / "));
    assert!(adapter.contains("Telemetry: disabled"), "{adapter}");
    assert!(
        adapter.contains("Anonymous ID:              (not initialized)"),
        "{adapter}"
    );
}
