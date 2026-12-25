#![cfg(unix)]

mod stub;

use std::collections::BTreeMap;
use std::process::{Child, Command, Stdio};
use std::time::{Duration, Instant};

use busfactory_depot_core::report::{FinalReport, PassengerManifest, TRIP_ENV, URL_ENV};
use busfactory_depot_core::{TripId, TicketId};
use hmac::{Hmac, Mac};
use sha2::Sha256;
use tempfile::TempDir;

const TOKEN: &str = "trip-token-9f2c";

struct Passenger {
    stub: stub::Stub,
    id: String,
    dir: TempDir,
}

impl Passenger {
    fn new(script: &str, ack: bool) -> Self {
        let stub = stub::serve("127.0.0.1:0", None);
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join("token"), format!("{TOKEN}\n")).unwrap();
        let trip_id = TripId::new();
        let id = trip_id.to_string();
        let manifest = PassengerManifest {
            ticket_id: TicketId::new(),
            trip_id,
            argv: vec!["sh".into(), "-c".into(), script.into()],
            cwd: ".".into(),
            env: BTreeMap::from([(
                "FLAG".to_string(),
                dir.path().join("flag").display().to_string(),
            )]),
            luggage: None,
            extra_luggage: BTreeMap::new(),
            execution_timeout_seconds: 120,
            parcels: Vec::new(),
            max_log_bytes: 1 << 20,
            max_parcel_bytes: 1 << 20,
            report_retry_seconds: 1800,
            max_memory_stall_seconds: None,
        };
        stub.trips.lock().unwrap().insert(
            id.clone(),
            stub::Trip {
                token: TOKEN.into(),
                manifest: Some(manifest),
                ack,
                ..Default::default()
            },
        );
        Self { stub, id, dir }
    }

    fn spawn(&self) -> Child {
        Command::new(env!("CARGO_BIN_EXE_depot-runner"))
            .env(URL_ENV, format!("http://{}", self.stub.address))
            .env(TRIP_ENV, &self.id)
            .env("DEPOT_TOKEN_FILE", self.dir.path().join("token"))
            .env("DEPOT_CA_FILE", self.dir.path().join("ca"))
            .env("DEPOT_WORK_DIR", self.dir.path().join("work"))
            .env("DEPOT_MEMORY_EVENTS", self.dir.path().join("memory.events"))
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .unwrap()
    }

    fn set(&self, change: impl FnOnce(&mut stub::Trip)) {
        change(
            self.stub
                .trips
                .lock()
                .unwrap()
                .get_mut(&self.id)
                .unwrap(),
        );
    }

    fn output(&self) -> String {
        self.stub.trips.lock().unwrap()[&self.id].output()
    }

    fn reports(&self) -> Vec<FinalReport> {
        self.stub.trips.lock().unwrap()[&self.id].reports.clone()
    }

    fn wait_for_output(&self, text: &str) {
        let end = Instant::now() + Duration::from_secs(30);
        while !self.output().contains(text) {
            assert!(Instant::now() < end, "never saw {text:?}");
            std::thread::sleep(Duration::from_millis(50));
        }
    }

    fn with_report_retry(&self, seconds: u64) {
        self.set(|a| {
            let mut value = serde_json::to_value(a.manifest.take().unwrap()).unwrap();
            value["report_retry_seconds"] = seconds.into();
            a.manifest = Some(serde_json::from_value(value).unwrap());
        });
    }

    fn release_flag(&self) {
        std::fs::write(self.dir.path().join("flag"), "go").unwrap();
    }
}

fn finish(child: Child) -> (i32, String, String) {
    let out = child.wait_with_output().unwrap();
    (
        out.status.code().unwrap(),
        String::from_utf8_lossy(&out.stdout).into_owned(),
        String::from_utf8_lossy(&out.stderr).into_owned(),
    )
}

const HOLD: &str = "echo one; while [ ! -e \"$FLAG\" ]; do sleep 0.1; done; echo two";

#[test]
fn a_coordinator_that_is_down_mid_run_gets_everything_when_it_returns() {
    let passenger = Passenger::new(HOLD, true);
    let child = passenger.spawn();
    passenger.wait_for_output("one");
    passenger.set(|a| a.down = true);
    std::thread::sleep(Duration::from_secs(1));
    passenger.release_flag();
    std::thread::sleep(Duration::from_secs(7));
    passenger.set(|a| a.down = false);
    let (code, _, stderr) = finish(child);
    assert_eq!(code, 0, "{stderr}");
    assert_eq!(passenger.output(), "one\ntwo\n");
    let reports = passenger.reports();
    assert_eq!(reports.len(), 1, "{stderr}");
    assert_eq!(reports[0].command_exit_code, Some(0));
    assert_eq!(reports[0].last_log_seq, 2);
}

#[test]
fn a_coordinator_that_is_down_at_the_end_of_the_run_gets_the_report() {
    let passenger = Passenger::new("sleep 1; echo done", true);
    let child = passenger.spawn();
    std::thread::sleep(Duration::from_millis(500));
    passenger.set(|a| a.down = true);
    std::thread::sleep(Duration::from_secs(6));
    passenger.set(|a| a.down = false);
    let (code, _, stderr) = finish(child);
    assert_eq!(code, 0, "{stderr}");
    assert_eq!(passenger.output(), "done\n");
    assert_eq!(passenger.reports().len(), 1, "{stderr}");
}

#[test]
fn the_last_stdout_line_is_the_signed_report() {
    let passenger = Passenger::new("echo hi", true);
    let (code, stdout, stderr) = finish(passenger.spawn());
    assert_eq!(code, 0, "{stderr}");
    let last = stdout.lines().last().unwrap_or_default();
    let rest = last.strip_prefix("depot-report ").unwrap_or_else(|| {
        panic!("the last stdout line is not a report: {stdout:?}");
    });
    let (sig, json) = rest.split_once(' ').unwrap();
    let mut mac = Hmac::<Sha256>::new_from_slice(TOKEN.as_bytes()).unwrap();
    mac.update(json.as_bytes());
    let expected: String = mac
        .finalize()
        .into_bytes()
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect();
    assert_eq!(sig, expected);
    let line: FinalReport = serde_json::from_str(json).unwrap();
    assert_eq!(line, passenger.reports()[0]);
}

#[test]
fn the_runner_holds_for_report_retry_then_leaves_a_signed_line() {
    let passenger = Passenger::new("sleep 1; echo hi", true);
    passenger.with_report_retry(4);
    let started = Instant::now();
    let mut child = passenger.spawn();
    std::thread::sleep(Duration::from_millis(500));
    passenger.set(|a| a.down = true);
    std::thread::sleep(Duration::from_millis(2000));
    assert!(
        child.try_wait().unwrap().is_none(),
        "it left before report_retry"
    );
    let (code, stdout, _) = finish(child);
    assert!(started.elapsed() < Duration::from_secs(25));
    assert_ne!(code, 0);
    let last = stdout.lines().last().unwrap_or_default();
    assert!(last.starts_with("depot-report "), "{stdout:?}");
    assert!(passenger.reports().is_empty());
}

#[test]
fn a_batch_the_coordinator_forgot_is_sent_again_from_its_ack() {
    let passenger = Passenger::new("echo a; sleep 1; echo b; sleep 1; echo c", true);
    passenger.set(|a| a.forget_posts = 1);
    let (code, _, stderr) = finish(passenger.spawn());
    assert_eq!(code, 0, "{stderr}");
    assert_eq!(passenger.output(), "a\nb\nc\n");
    assert_eq!(passenger.reports().len(), 1, "{stderr}");
}

#[test]
fn a_coordinator_that_never_acks_counts_as_having_everything() {
    let passenger = Passenger::new("echo a; sleep 1; echo b; sleep 1; echo c", false);
    let (code, _, stderr) = finish(passenger.spawn());
    assert_eq!(code, 0, "{stderr}");
    assert_eq!(passenger.output(), "a\nb\nc\n");
    assert_eq!(passenger.reports().len(), 1, "{stderr}");
}

#[test]
fn a_command_that_ends_mid_line_still_leaves_the_report_on_its_own_line() {
    let passenger = Passenger::new("printf partial", true);
    let (code, stdout, stderr) = finish(passenger.spawn());
    assert_eq!(code, 0, "{stderr}");
    assert!(stdout.starts_with("partial\ndepot-report "), "{stdout:?}");
}

#[test]
fn a_term_after_the_command_ended_leaves_the_signed_line_and_goes() {
    let passenger = Passenger::new("sleep 1; echo hi", true);
    passenger.with_report_retry(20);
    let child = passenger.spawn();
    std::thread::sleep(Duration::from_millis(500));
    passenger.set(|a| a.down = true);
    std::thread::sleep(Duration::from_millis(2000));
    let sent = Command::new("kill")
        .arg("-TERM")
        .arg(child.id().to_string())
        .status()
        .unwrap();
    assert!(sent.success());
    let started = Instant::now();
    let (code, stdout, _) = finish(child);
    assert!(started.elapsed() < Duration::from_secs(10));
    assert_ne!(code, 0);
    let last = stdout.lines().last().unwrap_or_default();
    assert!(last.starts_with("depot-report "), "{stdout:?}");
}
