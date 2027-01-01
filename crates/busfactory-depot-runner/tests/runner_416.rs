//! #416: the runner against a stand-in coordinator. The command runs for real in this container.
#![cfg(unix)]

mod stub;

use std::collections::BTreeMap;
use std::path::Path;
use std::process::{Child, Command, Stdio};
use std::time::{Duration, Instant};

use busfactory_depot_core::luggage::{pack, LuggageManifest, PackOptions};
use busfactory_depot_core::report::{
    FinalReport, PassengerManifest, Termination, TRIP_ENV, URL_ENV,
};
use busfactory_depot_core::{ErrorCode, OomEvidence, OutcomeKind, ParcelPattern, TicketId, TripId};
use tempfile::TempDir;

const TOKEN: &str = "trip-token-9f2c";

struct Passenger {
    stub: stub::Stub,
    id: String,
    dir: TempDir,
}

impl Passenger {
    fn new(argv: &[&str], tls: bool) -> Self {
        let stub = stub::serve("127.0.0.1:0", tls.then_some("127.0.0.1"));
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join("token"), format!("{TOKEN}\n")).unwrap();
        if let Some(ca) = &stub.ca_pem {
            std::fs::write(dir.path().join("ca"), ca).unwrap();
        }
        let trip_id = TripId::new();
        let id = trip_id.to_string();
        let manifest = PassengerManifest {
            ticket_id: TicketId::new(),
            trip_id,
            argv: argv.iter().map(|a| a.to_string()).collect(),
            cwd: ".".into(),
            env: BTreeMap::new(),
            luggage: None,
            extra_luggage: BTreeMap::new(),
            execution_timeout_seconds: 60,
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
                ..Default::default()
            },
        );
        Self { stub, id, dir }
    }

    fn edit(&self, change: impl FnOnce(&mut PassengerManifest)) {
        let mut trips = self.stub.trips.lock().unwrap();
        change(trips.get_mut(&self.id).unwrap().manifest.as_mut().unwrap());
    }

    fn luggage(&self, manifest: LuggageManifest, archive: Vec<u8>) {
        self.edit(|m| m.luggage = Some(manifest.digest()));
        let mut trips = self.stub.trips.lock().unwrap();
        trips.get_mut(&self.id).unwrap().luggage = Some((manifest, archive));
    }

    fn extra(&self, name: &str, manifest: LuggageManifest, archive: Vec<u8>) {
        self.edit(|m| {
            m.extra_luggage.insert(name.to_string(), manifest.digest());
        });
        let mut trips = self.stub.trips.lock().unwrap();
        trips
            .get_mut(&self.id)
            .unwrap()
            .extras
            .insert(name.to_string(), (manifest, archive));
    }

    fn command(&self) -> Command {
        let scheme = if self.stub.ca_pem.is_some() {
            "https"
        } else {
            "http"
        };
        let mut command = Command::new(env!("CARGO_BIN_EXE_depot-runner"));
        command
            .env(URL_ENV, format!("{scheme}://{}", self.stub.address))
            .env(TRIP_ENV, &self.id)
            .env("DEPOT_TOKEN_FILE", self.dir.path().join("token"))
            .env("DEPOT_CA_FILE", self.dir.path().join("ca"))
            .env("DEPOT_WORK_DIR", self.dir.path().join("work"))
            .env("DEPOT_MEMORY_EVENTS", self.dir.path().join("memory.events"))
            .env("DEPOT_MEMORY_PEAK", self.dir.path().join("memory.peak"))
            .env("DEPOT_CPU_STAT", self.dir.path().join("cpu.stat"))
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        command
    }

    /// The runner's own exit code, and the one report it sent.
    fn run(&self) -> (i32, FinalReport) {
        let status = self.command().output().unwrap();
        let code = status.status.code().unwrap();
        (code, self.report(&String::from_utf8_lossy(&status.stderr)))
    }

    fn report(&self, stderr: &str) -> FinalReport {
        let trips = self.stub.trips.lock().unwrap();
        let reports = &trips[&self.id].reports;
        assert_eq!(reports.len(), 1, "one report; runner said: {stderr}");
        reports[0].clone()
    }

    fn output(&self) -> String {
        self.stub.trips.lock().unwrap()[&self.id].output()
    }

    fn wait_for_output(&self, text: &str, child: &mut Child) {
        let end = Instant::now() + Duration::from_secs(30);
        while !self.output().contains(text) {
            assert!(
                child.try_wait().unwrap().is_none(),
                "the runner ended early"
            );
            assert!(Instant::now() < end, "{text:?} never arrived");
            std::thread::sleep(Duration::from_millis(20));
        }
    }
}

/// A repository with one committed file that has since changed, and one that was never added.
fn worktree() -> TempDir {
    let dir = tempfile::tempdir().unwrap();
    let git = |args: &[&str]| {
        let ok = Command::new("git")
            .current_dir(dir.path())
            .args(["-c", "user.name=t", "-c", "user.email=t@example.invalid"])
            .args(args)
            .status()
            .unwrap();
        assert!(ok.success());
    };
    git(&["init", "-q"]);
    std::fs::create_dir(dir.path().join("sub")).unwrap();
    std::fs::write(dir.path().join("sub/tracked"), "committed\n").unwrap();
    git(&["add", "."]);
    git(&["commit", "-qm", "one"]);
    std::fs::write(dir.path().join("sub/tracked"), "uncommitted\n").unwrap();
    std::fs::write(dir.path().join("sub/untracked"), "never added\n").unwrap();
    dir
}

fn packed(tree: &Path) -> (LuggageManifest, Vec<u8>) {
    let out = tempfile::tempdir().unwrap();
    let archive = out.path().join("a.tar.zst");
    let packed = pack(
        tree,
        &archive,
        &PackOptions {
            exclude: &[],
            limits: Default::default(),
            progress: None,
            no_git: false,
        },
    )
    .unwrap();
    (packed.manifest, std::fs::read(archive).unwrap())
}

fn alive(pid: &str) -> bool {
    // A zombie still has a /proc entry; it is not running.
    std::fs::read_to_string(format!("/proc/{pid}/stat"))
        .is_ok_and(|stat| !stat.rsplit(')').next().unwrap_or("").starts_with(" Z"))
}

const SCCACHE_STATS: &str = r#"{"stats":{"compile_requests":5,"cache_hits":{"counts":{"Rust":3}},"cache_misses":{"counts":{"Rust":1}},"cache_write_duration":{"secs":1,"nanos":0},"cache_read_hit_duration":{"secs":2,"nanos":0},"compiler_write_duration":{"secs":30,"nanos":0}}}"#;

fn with_fake_sccache(passenger: &Passenger) -> Command {
    let bin = passenger.dir.path().join("bin");
    std::fs::create_dir_all(&bin).unwrap();
    let script = bin.join("sccache");
    std::fs::write(&script, format!("#!/bin/sh\necho '{SCCACHE_STATS}'\n")).unwrap();
    std::fs::set_permissions(&script, std::os::unix::fs::PermissionsExt::from_mode(0o755)).unwrap();
    let mut command = passenger.command();
    let path = format!(
        "{}:{}",
        bin.display(),
        std::env::var("PATH").unwrap_or_default()
    );
    command.env("PATH", path);
    command
}

#[test]
fn the_report_carries_the_cache_hits_when_sccache_is_on() {
    let passenger = Passenger::new(&["true"], false);
    passenger.edit(|m| {
        m.env
            .insert("SCCACHE_DIR".into(), "/tmp/sccache-595".into());
    });
    let output = with_fake_sccache(&passenger).output().unwrap();
    assert_eq!(output.status.code(), Some(0));
    let report = passenger.report(&String::from_utf8_lossy(&output.stderr));
    let cache = report.cache.expect("cache stats in the report");
    assert_eq!((cache.hits, cache.misses), (3, 1));
    assert_eq!(
        (cache.compile_ms, cache.cache_read_ms, cache.cache_write_ms),
        (30_000, 2_000, 1_000)
    );
}

#[test]
fn the_report_has_no_cache_section_when_sccache_is_off() {
    let passenger = Passenger::new(&["true"], false);
    let output = with_fake_sccache(&passenger).output().unwrap();
    assert_eq!(output.status.code(), Some(0));
    assert_eq!(
        passenger
            .report(&String::from_utf8_lossy(&output.stderr))
            .cache,
        None
    );
}

#[test]
fn arguments_stay_literal_without_a_shell() {
    let passenger = Passenger::new(
        &[
            "printf",
            "[%s]\\n",
            "a b",
            "$HOME",
            "; echo injected",
            "*",
            "`id`",
            "",
            "'q\"",
        ],
        false,
    );
    let (code, report) = passenger.run();
    assert_eq!(code, 0);
    assert_eq!(report.termination, Termination::Exited);
    assert_eq!(report.outcome().outcome, OutcomeKind::Succeeded);
    assert_eq!(
        passenger.output(),
        "[a b]\n[$HOME]\n[; echo injected]\n[*]\n[`id`]\n[]\n['q\"]\n"
    );
}

#[test]
fn the_card_swarm_assigned_is_named_in_the_passenger_log() {
    let passenger = Passenger::new(&["echo", "hello"], false);
    let mut command = passenger.command();
    command.env("DOCKER_RESOURCE_NVIDIA-GPU", "GPU-4f2a");
    let status = command.output().unwrap();
    assert_eq!(status.status.code(), Some(0));
    let output = passenger.output();
    assert!(output.contains("depot: GPU GPU-4f2a\n"), "{output:?}");
    assert!(output.contains("hello\n"), "{output:?}");
}

#[test]
fn a_passenger_with_no_card_has_no_gpu_line() {
    let passenger = Passenger::new(&["echo", "hello"], false);
    let (code, _) = passenger.run();
    assert_eq!(code, 0);
    assert_eq!(passenger.output(), "hello\n");
}

#[test]
fn the_uncommitted_tree_is_what_runs() {
    let tree = worktree();
    let (manifest, archive) = packed(tree.path());
    let passenger = Passenger::new(&["cat", "tracked", "untracked"], false);
    passenger.luggage(manifest, archive);
    passenger.edit(|m| m.cwd = "sub".into());
    let (code, _) = passenger.run();
    assert_eq!(code, 0);
    assert_eq!(passenger.output(), "uncommitted\nnever added\n");
    // The private directory is gone with the trip.
    assert!(!passenger
        .dir
        .path()
        .join("work")
        .join(&passenger.id)
        .exists());
}

#[test]
fn the_command_gets_an_allowlisted_environment_and_a_private_home() {
    let passenger = Passenger::new(&["env"], false);
    passenger.edit(|m| {
        m.env.insert("ASKED_FOR".into(), "yes".into());
        m.env.insert("DEPOT_SNEAKY".into(), "no".into());
    });
    let output = passenger
        .command()
        .env("HOST_SECRET", "do-not-pass")
        .output()
        .unwrap();
    assert!(output.status.success());
    let env = passenger.output();
    assert!(env.contains("ASKED_FOR=yes"));
    assert!(env.contains("PATH="));
    assert!(env.contains(&format!(
        "HOME={}",
        passenger
            .dir
            .path()
            .join("work")
            .join(&passenger.id)
            .display()
    )));
    for absent in ["HOST_SECRET", "do-not-pass", "DEPOT_", TOKEN] {
        assert!(!env.contains(absent), "{absent} reached the command: {env}");
    }
    // And the token is in neither of the runner's own streams.
    for stream in [output.stdout, output.stderr] {
        assert!(!String::from_utf8_lossy(&stream).contains(TOKEN));
    }
}

#[test]
fn every_way_of_ending_is_a_different_outcome() {
    let mut seen = Vec::new();
    let mut check = |passenger: Passenger, code: i32, termination: Termination| {
        let (got, report) = passenger.run();
        assert_eq!((got, report.termination), (code, termination), "{report:?}");
        let outcome = report.outcome();
        let key = format!(
            "{:?}/{:?}/{:?}/{:?}",
            outcome.outcome, outcome.error_code, report.termination, report.command_exit_code
        );
        assert!(!seen.contains(&key), "{key} twice");
        seen.push(key);
    };

    check(
        Passenger::new(&["sh", "-c", "exit 3"], false),
        3,
        Termination::Exited,
    );
    check(
        Passenger::new(&["sh", "-c", "kill -KILL $$"], false),
        137,
        Termination::Signalled,
    );
    let timeout = Passenger::new(&["sleep", "60"], false);
    timeout.edit(|m| m.execution_timeout_seconds = 1);
    check(timeout, 204, Termination::TimedOut);
    check(
        Passenger::new(&["/nonexistent/program"], false),
        127,
        Termination::SpawnFailed,
    );

    let tree = worktree();
    let (manifest, mut archive) = packed(tree.path());
    let middle = archive.len() / 2;
    archive[middle] ^= 0xff;
    let corrupt = Passenger::new(&["echo", "ran"], false);
    corrupt.luggage(manifest, archive);
    let (code, report) = corrupt.run();
    assert_eq!(
        (code, report.termination),
        (205, Termination::LuggageInvalid)
    );
    assert_eq!(report.outcome().error_code, Some(ErrorCode::LuggageInvalid));
    assert_eq!(report.outcome().outcome, OutcomeKind::InfrastructureFailed);
    assert_eq!(corrupt.output(), "", "the command must not have run");
}

#[test]
fn a_timeout_takes_the_whole_process_group_with_it() {
    // The child ignores TERM, so only the group kill ends it.
    let passenger = Passenger::new(
        &[
            "sh",
            "-c",
            "(trap '' TERM; exec sleep 60) & echo pid=$!; sleep 60",
        ],
        false,
    );
    passenger.edit(|m| m.execution_timeout_seconds = 1);
    let started = Instant::now();
    let (code, report) = passenger.run();
    assert_eq!((code, report.termination), (204, Termination::TimedOut));
    assert!(started.elapsed() < Duration::from_secs(30));
    let pid = passenger
        .output()
        .trim()
        .trim_start_matches("pid=")
        .to_string();
    assert!(!alive(&pid), "process {pid} survived the timeout");
}

#[test]
fn a_command_that_leaves_a_child_behind_does_not_hang_the_runner() {
    let passenger = Passenger::new(&["sh", "-c", "sleep 60 & echo pid=$!"], false);
    let started = Instant::now();
    let (code, report) = passenger.run();
    assert_eq!((code, report.termination), (0, Termination::Exited));
    assert!(started.elapsed() < Duration::from_secs(30));
    let pid = passenger
        .output()
        .trim()
        .trim_start_matches("pid=")
        .to_string();
    assert!(!alive(&pid), "process {pid} was left running");
}

#[test]
fn terminating_the_runner_stops_the_command_and_says_cancelled() {
    let passenger = Passenger::new(&["sh", "-c", "echo pid=$$; exec sleep 60"], false);
    let mut child = passenger.command().spawn().unwrap();
    passenger.wait_for_output("pid=", &mut child);
    let pid = passenger
        .output()
        .trim()
        .trim_start_matches("pid=")
        .to_string();
    let killed = Command::new("kill")
        .args(["-TERM", &child.id().to_string()])
        .status()
        .unwrap();
    assert!(killed.success());
    assert_eq!(child.wait().unwrap().code(), Some(203));
    let report = passenger.report("");
    assert_eq!(report.termination, Termination::Cancelled);
    assert_eq!(report.outcome().outcome, OutcomeKind::Cancelled);
    assert!(!alive(&pid), "process {pid} survived the cancel");
}

#[test]
fn a_memory_kill_is_read_from_the_cgroup_even_when_the_command_carries_on() {
    let passenger = Passenger::new(
        &["sh", "-c", "echo 'oom_kill 1' > \"$EVENTS\"; exit 3"],
        false,
    );
    let events = passenger.dir.path().join("memory.events");
    std::fs::write(&events, "oom 0\noom_kill 0\n").unwrap();
    passenger.edit(|m| {
        m.env.insert("EVENTS".into(), events.display().to_string());
    });
    let (code, report) = passenger.run();
    assert_eq!(code, 3);
    assert!(report.oom_killed);
    assert_eq!(report.outcome().oom, OomEvidence::Proven);
    assert_eq!(report.outcome().error_code, Some(ErrorCode::OutOfMemory));
}

#[test]
fn the_peak_memory_of_the_cgroup_goes_into_the_report_596() {
    let passenger = Passenger::new(&["sh", "-c", "exit 0"], false);
    std::fs::write(passenger.dir.path().join("memory.peak"), "734003200\n").unwrap();
    let (code, report) = passenger.run();
    assert_eq!(code, 0);
    assert_eq!(report.peak_memory_bytes, Some(734_003_200));
}

#[test]
fn no_peak_is_reported_where_the_cgroup_has_none_596() {
    let passenger = Passenger::new(&["sh", "-c", "exit 0"], false);
    let (_, report) = passenger.run();
    assert_eq!(report.peak_memory_bytes, None);
}

#[test]
fn the_cpu_time_of_the_passenger_is_reported() {
    let passenger = Passenger::new(&["sh", "-c", "echo 'usage_usec 1500100' > \"$CPU\""], false);
    let cpu = passenger.dir.path().join("cpu.stat");
    std::fs::write(&cpu, "usage_usec 100\nuser_usec 60\nsystem_usec 40\n").unwrap();
    passenger.edit(|m| {
        m.env.insert("CPU".into(), cpu.display().to_string());
    });
    let (code, report) = passenger.run();
    assert_eq!(code, 0);
    assert_eq!(report.cpu_usec, Some(1500000));
}

#[test]
fn a_cgroup_that_cannot_be_read_leaves_the_cpu_time_out() {
    let passenger = Passenger::new(&["true"], false);
    let (code, report) = passenger.run();
    assert_eq!(code, 0);
    assert_eq!(report.cpu_usec, None);
}

#[test]
fn logs_are_sequenced_split_by_stream_and_bounded() {
    let passenger = Passenger::new(
        &[
            "sh",
            "-c",
            "echo out; sleep 0.2; echo err >&2; sleep 0.2; head -c 100000 /dev/zero",
        ],
        false,
    );
    passenger.edit(|m| m.max_log_bytes = 4096);
    let (code, report) = passenger.run();
    assert_eq!(code, 0);
    assert!(report.logs_truncated);
    let trips = passenger.stub.trips.lock().unwrap();
    let logs = &trips[&passenger.id].logs;
    let seqs: Vec<u64> = logs.iter().map(|c| c.seq).collect();
    assert_eq!(seqs, (1..=report.last_log_seq).collect::<Vec<_>>());
    assert_eq!(logs.iter().map(|c| c.data.len()).sum::<usize>(), 4096);
    assert_eq!(
        serde_json::to_value(logs[1].stream).unwrap(),
        serde_json::json!("stderr")
    );
}

#[test]
fn a_required_parcel_is_never_silently_a_success() {
    let passenger = Passenger::new(&["true"], false);
    passenger.edit(|m| {
        m.parcels = vec![ParcelPattern {
            glob: "target/app".into(),
            required: true,
        }]
    });
    let (code, report) = passenger.run();
    assert_eq!(code, 0);
    assert_eq!(report.missing_parcels, ["target/app"]);
    assert_eq!(report.outcome().outcome, OutcomeKind::CommandFailed);
    assert_eq!(report.outcome().error_code, Some(ErrorCode::ParcelMissing));
}

// #424: the coordinator takes one upload per trip at a time, and may still count a try that
// broke off. The runner asks again instead of losing the parcel.
#[test]
fn a_busy_coordinator_is_asked_again_for_a_parcel_424() {
    let passenger = Passenger::new(&["sh", "-c", "echo built > app"], false);
    passenger.edit(|m| {
        m.parcels = vec![ParcelPattern {
            glob: "app".into(),
            required: true,
        }]
    });
    passenger
        .stub
        .trips
        .lock()
        .unwrap()
        .get_mut(&passenger.id)
        .unwrap()
        .busy_uploads = 1;
    let (code, report) = passenger.run();
    assert_eq!(code, 0);
    assert_eq!(report.collection_error, None);
    assert_eq!(report.parcels.len(), 1);
    assert_eq!(
        passenger.stub.trips.lock().unwrap()[&passenger.id]
            .uploaded
            .len(),
        1
    );
}

#[test]
fn a_report_that_cannot_be_delivered_is_not_a_zero_exit() {
    let passenger = Passenger::new(&["true"], false);
    passenger.edit(|m| m.report_retry_seconds = 2);
    passenger
        .stub
        .trips
        .lock()
        .unwrap()
        .get_mut(&passenger.id)
        .unwrap()
        .refuse_report = true;
    assert_eq!(
        passenger.command().output().unwrap().status.code(),
        Some(205)
    );
}

#[test]
fn tls_is_checked_against_the_fleet_ca() {
    let passenger = Passenger::new(&["echo", "over tls"], true);
    let (code, _) = passenger.run();
    assert_eq!(code, 0);
    assert_eq!(passenger.output(), "over tls\n");

    // Another fleet's CA: nothing is fetched, nothing runs.
    let passenger = Passenger::new(&["echo", "ran"], true);
    let other = Passenger::new(&["true"], true);
    std::fs::copy(other.dir.path().join("ca"), passenger.dir.path().join("ca")).unwrap();
    assert_eq!(
        passenger.command().output().unwrap().status.code(),
        Some(205)
    );
    assert_eq!(passenger.output(), "");
    assert!(passenger.stub.trips.lock().unwrap()[&passenger.id]
        .reports
        .is_empty());
}

#[test]
fn a_token_never_goes_over_plain_http_to_another_machine() {
    let passenger = Passenger::new(&["true"], false);
    let output = passenger
        .command()
        .env(URL_ENV, "http://coordinator.example:8787")
        .output()
        .unwrap();
    assert_eq!(output.status.code(), Some(205));
    assert!(String::from_utf8_lossy(&output.stderr).contains("https"));
}

#[test]
fn another_trips_token_gets_nothing() {
    let passenger = Passenger::new(&["echo", "ran"], false);
    std::fs::write(passenger.dir.path().join("token"), "someone-else").unwrap();
    assert_eq!(
        passenger.command().output().unwrap().status.code(),
        Some(205)
    );
    assert!(passenger.stub.trips.lock().unwrap()[&passenger.id]
        .reports
        .is_empty());
}

fn plain_tree(files: &[(&str, &str)]) -> TempDir {
    let dir = tempfile::tempdir().unwrap();
    for (name, content) in files {
        std::fs::write(dir.path().join(name), content).unwrap();
    }
    dir
}

#[test]
fn j588_each_extra_tree_is_unpacked_beside_the_source_and_named_by_its_variable() {
    let main = plain_tree(&[("main.txt", "main\n")]);
    let app = plain_tree(&[("app.txt", "app\n")]);
    let docs = plain_tree(&[("docs.txt", "docs\n")]);
    let passenger = Passenger::new(
        &[
            "sh",
            "-c",
            "cat main.txt \"$APP_DIR/app.txt\" \"$DOCS_DIR/docs.txt\"; test \"$APP_DIR\" != \"$DOCS_DIR\"",
        ],
        false,
    );
    let (manifest, archive) = packed(main.path());
    passenger.luggage(manifest, archive);
    let (manifest, archive) = packed(app.path());
    passenger.extra("APP_DIR", manifest, archive);
    let (manifest, archive) = packed(docs.path());
    passenger.extra("DOCS_DIR", manifest, archive);
    let (code, report) = passenger.run();
    assert_eq!(code, 0);
    assert_eq!(report.termination, Termination::Exited);
    assert_eq!(report.command_exit_code, Some(0));
    assert_eq!(passenger.output(), "main\napp\ndocs\n");
    assert!(!passenger
        .dir
        .path()
        .join("work")
        .join(&passenger.id)
        .exists());
}

#[test]
fn j588_an_extra_tree_stays_out_of_the_main_source_and_of_the_parcels() {
    let main = plain_tree(&[("main.txt", "main\n")]);
    let app = plain_tree(&[("app.txt", "app\n")]);
    let passenger = Passenger::new(&["sh", "-c", "ls; ls \"$APP_DIR\""], false);
    let (manifest, archive) = packed(main.path());
    passenger.luggage(manifest, archive);
    let (manifest, archive) = packed(app.path());
    passenger.extra("APP_DIR", manifest, archive);
    let (code, _) = passenger.run();
    assert_eq!(code, 0);
    assert_eq!(passenger.output(), "main.txt\napp.txt\n");
}

#[test]
fn j588_a_corrupt_extra_tree_stops_the_passenger_before_the_command_runs() {
    let main = plain_tree(&[("main.txt", "main\n")]);
    let app = plain_tree(&[("app.txt", "app\n")]);
    let passenger = Passenger::new(&["echo", "ran"], false);
    let (manifest, archive) = packed(main.path());
    passenger.luggage(manifest, archive);
    let (manifest, mut archive) = packed(app.path());
    let middle = archive.len() / 2;
    archive[middle] ^= 0xff;
    passenger.extra("APP_DIR", manifest, archive);
    let (code, report) = passenger.run();
    assert_eq!(
        (code, report.termination),
        (205, Termination::LuggageInvalid)
    );
    assert_eq!(passenger.output(), "", "the command must not have run");
}

#[test]
fn j588_an_extra_variable_cannot_be_overridden_by_the_passenger_env() {
    let main = plain_tree(&[("main.txt", "main\n")]);
    let app = plain_tree(&[("app.txt", "app\n")]);
    let passenger = Passenger::new(&["sh", "-c", "cat \"$APP_DIR/app.txt\""], false);
    let (manifest, archive) = packed(main.path());
    passenger.luggage(manifest, archive);
    let (manifest, archive) = packed(app.path());
    passenger.extra("APP_DIR", manifest, archive);
    passenger.edit(|m| {
        m.env.insert("APP_DIR".into(), "/nowhere".into());
    });
    let (code, _) = passenger.run();
    assert_eq!(code, 0);
    assert_eq!(passenger.output(), "app\n");
}

#[test]
fn a_set_cut_at_the_cap_is_counted_per_glob_911() {
    let passenger = Passenger::new(
        &[
            "sh",
            "-c",
            "mkdir out; i=0; while [ $i -lt 1005 ]; do echo $i > out/f$i; i=$((i+1)); done",
        ],
        false,
    );
    passenger.edit(|m| {
        m.parcels = vec![ParcelPattern {
            glob: "out/**".into(),
            required: false,
        }]
    });
    let (code, report) = passenger.run();
    assert_eq!(code, 0);
    assert_eq!(report.parcels.len(), 1000);
    let sent = serde_json::to_value(&report).unwrap();
    assert_eq!(
        sent["parcel_counts"],
        serde_json::json!([{"glob": "out/**", "matched": 1005, "kept": 1000}]),
        "{}",
        sent["parcel_counts"]
    );
}

#[test]
fn a_glob_that_matched_nothing_is_counted_and_said_in_the_report_911() {
    let passenger = Passenger::new(&["true"], false);
    passenger.edit(|m| {
        m.parcels = vec![ParcelPattern {
            glob: "out/**".into(),
            required: false,
        }]
    });
    let (code, report) = passenger.run();
    assert_eq!(code, 0);
    assert!(report.parcels.is_empty());
    let sent = serde_json::to_value(&report).unwrap();
    assert_eq!(
        sent["parcel_counts"],
        serde_json::json!([{"glob": "out/**", "matched": 0, "kept": 0}]),
        "{sent}"
    );
    assert!(
        report
            .collection_error
            .as_deref()
            .is_some_and(|e| e.contains("out/**")),
        "{:?}",
        report.collection_error
    );
}

#[test]
fn a_missing_required_parcel_next_to_an_empty_optional_one_stays_a_command_failure_911() {
    let passenger = Passenger::new(&["true"], false);
    passenger.edit(|m| {
        m.parcels = vec![
            ParcelPattern {
                glob: "need/**".into(),
                required: true,
            },
            ParcelPattern {
                glob: "opt/**".into(),
                required: false,
            },
        ]
    });
    let (code, report) = passenger.run();
    assert_eq!(code, 0);
    let outcome = report.outcome();
    assert_eq!(
        outcome.outcome,
        OutcomeKind::CommandFailed,
        "{outcome:?} {:?}",
        report.collection_error
    );
    assert_eq!(outcome.error_code, Some(ErrorCode::ParcelMissing));
}

#[test]
fn a_glob_that_kept_everything_adds_no_warning_911() {
    let passenger = Passenger::new(&["sh", "-c", "mkdir out; echo x > out/a"], false);
    passenger.edit(|m| {
        m.parcels = vec![ParcelPattern {
            glob: "out/**".into(),
            required: false,
        }]
    });
    let (code, report) = passenger.run();
    assert_eq!(code, 0);
    assert_eq!(report.collection_error, None);
    let sent = serde_json::to_value(&report).unwrap();
    assert_eq!(
        sent["parcel_counts"],
        serde_json::json!([{"glob": "out/**", "matched": 1, "kept": 1}]),
        "{sent}"
    );
}
