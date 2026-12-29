#![cfg(target_os = "linux")]

mod common;

use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::os::unix::process::ExitStatusExt;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Output, Stdio};
use std::sync::OnceLock;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use busfactory_rigyard_admission::model::{
    Limits, Probe, ProbeResult, Request, Status, Submission, Who,
};
use busfactory_rigyard_admission::Error;
use busfactory_rigyard_journal::schema::Priority;
use busfactory_rigyard_wf::install;
use busfactory_rigyard_wf::owner::{self, Custody, Owner};
use busfactory_rigyard_wf::switch;
use common::*;
use sha2::{Digest, Sha256};
use uuid::Uuid;

const PROTECTED: &str =
    "{\n  \"env\": {\n    \"CLAUDE_CODE_SHELL_PREFIX\": \"/state/claude-shell\"\n  }\n}\n";

fn tick() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap()
        .as_secs()
}

fn sha(bytes: &[u8]) -> String {
    format!("{:x}", Sha256::digest(bytes))[..12].to_string()
}

struct Host {
    rig: Rig,
    alpha: PathBuf,
    beta: PathBuf,
}

#[derive(Debug, PartialEq)]
struct Files {
    alpha: Option<Vec<u8>>,
    beta: Option<Vec<u8>>,
    beta_dir: bool,
    machine: Vec<u8>,
}

#[derive(Debug)]
struct Pre {
    files: Files,
    custody: Option<Custody>,
    closed: bool,
    enabled: Vec<PathBuf>,
    saved: Vec<String>,
}

impl Host {
    fn new(slots: u32) -> Host {
        let rig = Rig::new();
        let alpha = rig.project("alpha");
        let beta = rig.project("beta");
        fs::create_dir_all(alpha.join(".claude")).unwrap();
        fs::write(alpha.join(".claude/settings.local.json"), PROTECTED).unwrap();
        rig.machine(
            &format!("slots = {slots}\nreserve_gb = 0"),
            &[&alpha, &beta],
        );
        let bin = rig.dir.path().join("bin/wave-factory");
        fs::create_dir_all(bin.parent().unwrap()).unwrap();
        fs::write(&bin, b"a patched build").unwrap();
        fs::create_dir_all(rig.state()).unwrap();
        fs::write(
            rig.state().join("install.json"),
            serde_json::json!({
                "pin": "709816c",
                "patch_sha": "x",
                "patched_sha": sha_full(b"a patched build"),
                "unpatched_sha": null,
                "bin": bin,
                "unpatched": null,
            })
            .to_string(),
        )
        .unwrap();
        let host = Host { rig, alpha, beta };
        host.register(slots);
        host
    }

    fn register(&self, slots: u32) {
        let id = [
            "/etc/machine-id",
            "/var/lib/dbus/machine-id",
            "/proc/sys/kernel/hostname",
        ]
        .iter()
        .filter_map(|file| fs::read_to_string(file).ok())
        .map(|text| text.trim().to_string())
        .find(|text| !text.is_empty())
        .unwrap_or_else(|| "local".to_string());
        let mut ledger = self.rig.ledger();
        let now = tick();
        ledger
            .record_probe(
                "local",
                &ProbeResult::Reported(Probe {
                    machine_id: id,
                    taken: now,
                    nano_cpus: 8_000_000_000,
                    memory_bytes: 16 << 30,
                    gpus: 0,
                    devices: Vec::new(),
                    labels: Vec::new(),
                }),
                now,
            )
            .unwrap();
        ledger
            .set_limits(
                "local",
                &Limits {
                    slots,
                    headroom_nano_cpus: 0,
                    headroom_memory_bytes: 0,
                    max_probe_age: 3600,
                },
                now,
            )
            .unwrap();
    }

    fn command(&self, args: &[&str], kill: Option<u32>) -> Command {
        let mut command = Command::new(CLI);
        self.rig.env(&mut command);
        command.env("XDG_RUNTIME_DIR", self.runtime_root());
        if let Some(n) = kill {
            command.env("RIGYARD_WF_KILL_AT", n.to_string());
        }
        command.args(args).stdin(Stdio::null());
        command
    }

    fn runtime_root(&self) -> PathBuf {
        self.rig.dir.path().join("run")
    }

    fn cli(&self, args: &[&str]) -> Output {
        self.command(args, None).output().unwrap()
    }

    fn cli_killed(&self, args: &[&str], at: u32) -> Output {
        self.command(args, Some(at)).output().unwrap()
    }

    fn cli_spawn(&self, args: &[&str]) -> Child {
        self.command(args, None)
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .unwrap()
    }

    fn ok(&self, args: &[&str]) -> String {
        let out = self.cli(args);
        assert!(
            out.status.success(),
            "{args:?}: {}",
            String::from_utf8_lossy(&out.stderr)
        );
        String::from_utf8_lossy(&out.stdout).into_owned()
    }

    fn files(&self) -> Files {
        Files {
            alpha: fs::read(self.alpha.join(".claude/settings.local.json")).ok(),
            beta: fs::read(self.beta.join(".claude/settings.local.json")).ok(),
            beta_dir: self.beta.join(".claude").exists(),
            machine: fs::read(self.rig.machine_toml()).unwrap(),
        }
    }

    fn custody(&self) -> Option<Custody> {
        owner::read(&self.rig.state()).unwrap()
    }

    fn closed(&self) -> bool {
        self.rig.ledger().is_closed().unwrap()
    }

    fn saved(&self) -> Vec<String> {
        let mut names: Vec<String> = fs::read_dir(self.rig.state().join("saved"))
            .map(|d| {
                d.filter_map(|e| e.ok())
                    .map(|e| e.file_name().to_string_lossy().into_owned())
                    .collect()
            })
            .unwrap_or_default();
        names.sort();
        names
    }

    fn pre(&self) -> Pre {
        let mut enabled: Vec<PathBuf> = switch::enabled(&self.rig.state())
            .into_iter()
            .map(|e| e.root)
            .collect();
        enabled.sort();
        Pre {
            files: self.files(),
            custody: self.custody(),
            closed: self.closed(),
            enabled,
            saved: self.saved(),
        }
    }

    fn journal_left(&self) -> bool {
        let state = self.rig.state();
        state.join("cutover.json").exists() || state.join("cutover").exists()
    }

    fn native_voice(&self) -> bool {
        matches!(
            owner::read(&self.rig.state()),
            Ok(Some(Custody {
                owner: Owner::Native,
                draining: false,
                ..
            }))
        )
    }

    fn rigyard_voice(&self) -> bool {
        let mut ledger = self.rig.ledger();
        let (job, now) = (Uuid::now_v7(), tick());
        let submission = Submission {
            job_id: job,
            attempt: 1,
            who: Who {
                project: "probe".into(),
                principal: "probe".into(),
                agent: "probe".into(),
            },
            priority: Priority::Normal,
            request: Request {
                nano_cpus: 0,
                memory_bytes: 0,
                slots: 1,
                gpus: 0,
                devices: Vec::new(),
                requires: Vec::new(),
                host: None,
            },
        };
        if ledger.submit(&submission, now).is_err() {
            return false;
        }
        let _ = ledger.admit(now);
        match ledger.status(job, 1, now) {
            Ok(Status::Admitted(admitted)) => {
                ledger.release(&admitted.reservation_id, now).unwrap();
                true
            }
            _ => {
                let _ = ledger.cancel(job, 1, now);
                false
            }
        }
    }

    fn assert_restored(&self, pre: &Pre, what: &str) {
        assert_eq!(self.files(), pre.files, "{what}: files");
        let now = self.pre();
        assert_eq!(now.enabled, pre.enabled, "{what}: projects that are on");
        assert_eq!(now.saved, pre.saved, "{what}: saved copies");
        assert_eq!(
            now.custody.map(|c| (c.owner, c.draining)),
            pre.custody.map(|c| (c.owner, c.draining)),
            "{what}: owner"
        );
        if let (Some(a), Some(b)) = (now.custody, pre.custody) {
            assert!(a.generation >= b.generation, "{what}: generation went back");
        }
        assert_eq!(now.closed, pre.closed, "{what}: ledger closed");
        assert!(!self.journal_left(), "{what}: journal left behind");
        assert_eq!(self.rig.active(), 0, "{what}: reservations leaked");
        let ledger = self.rig.ledger();
        assert!(ledger.check().unwrap().is_empty(), "{what}: ledger replay");
    }
}

fn sha_full(bytes: &[u8]) -> String {
    format!("{:x}", Sha256::digest(bytes))
}

fn native_start() -> (Host, Pre) {
    let host = Host::new(2);
    host.ok(&["cutover", "--to", "native"]);
    let pre = host.pre();
    (host, pre)
}

fn rigyard_start() -> (Host, Pre) {
    let host = Host::new(2);
    host.ok(&["cutover", "--to", "native"]);
    host.ok(&["cutover", "--to", "rigyard"]);
    let pre = host.pre();
    (host, pre)
}

fn killed_label(out: &Output) -> String {
    assert_eq!(
        out.status.signal(),
        Some(6),
        "the process was meant to be killed: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    String::from_utf8_lossy(&out.stderr)
        .lines()
        .find_map(|l| l.strip_prefix("killed at "))
        .unwrap_or("?")
        .to_string()
}

fn no_two_owners(host: &Host, where_: &str) -> (bool, bool) {
    let (native, rigyard) = (host.native_voice(), host.rigyard_voice());
    assert!(
        !(native && rigyard),
        "{where_}: native and rigyard could both start work"
    );
    (native, rigyard)
}

fn kill_matrix(start: fn() -> (Host, Pre), to: &str, name: &str) {
    let mut rows = 0;
    for n in 1.. {
        let (host, pre) = start();
        let out = host.cli_killed(&["cutover", "--to", to, "--drain-wait", "5"], n);
        if out.status.success() {
            println!(
                "EVIDENCE {name}: {} kill points, the {}th run finished",
                n - 1,
                n
            );
            assert!(n > 8, "{name}: only {} kill points", n - 1);
            break;
        }
        let label = killed_label(&out);
        let (native, rigyard) = no_two_owners(&host, &format!("{name} at {n}"));
        let owner_file = host.custody();
        let mut rollback_points = 0;
        for m in 1.. {
            let (again, again_pre) = start();
            assert!(!again
                .cli_killed(&["cutover", "--to", to, "--drain-wait", "5"], n)
                .status
                .success());
            let cut = again.cli_killed(&["cutover", "--rollback"], m);
            if cut.status.success() {
                rollback_points = m - 1;
                again.assert_restored(&again_pre, &format!("{name} at {n}, rollback never killed"));
                break;
            }
            let inner = killed_label(&cut);
            no_two_owners(
                &again,
                &format!("{name} at {n}, rollback killed at {m} ({inner})"),
            );
            again.ok(&["cutover", "--rollback"]);
            again.assert_restored(
                &again_pre,
                &format!("{name} at {n}, rollback killed at {m} ({inner})"),
            );
        }
        host.ok(&["cutover", "--rollback"]);
        host.assert_restored(&pre, &format!("{name} at {n}"));
        let files = host.files();
        println!(
            "EVIDENCE {name} step {n}: killed at {label} | owner file {owner_file:?} | native can start {native} | rigyard can start {rigyard} | rollback ok | settings alpha {} beta {} machine {} | ledger active 0 | rollback kill points {rollback_points}",
            files.alpha.as_deref().map_or("none".into(), sha),
            files.beta.as_deref().map_or("none".into(), sha),
            sha(&files.machine),
        );
        rows += 1;
    }
    assert!(rows > 8);
}

#[test]
fn killed_at_every_step_of_a_cutover_to_rigyard_at_most_one_owner_can_start_work_and_rollback_restores_everything_860(
) {
    kill_matrix(native_start, "rigyard", "native to rigyard");
}

#[test]
fn killed_at_every_step_of_a_cutover_to_native_at_most_one_owner_can_start_work_and_rollback_restores_everything_860(
) {
    kill_matrix(rigyard_start, "native", "rigyard to native");
}

fn heal_matrix(start: fn() -> (Host, Pre), to: Owner, name: &str) {
    for n in 1.. {
        let (host, pre) = start();
        let out = host.cli_killed(
            &["cutover", "--to", &to.to_string(), "--drain-wait", "5"],
            n,
        );
        if out.status.success() {
            assert!(n > 8);
            break;
        }
        let label = killed_label(&out);
        let hooked = switch::is_on(&host.rig.state(), &host.alpha.to_string_lossy());
        let mut job = host
            .rig
            .spawn(&host.alpha, "build PA", "crate tiny", "compile");
        job.wait_granted();
        assert_eq!(job.exit(), 0, "{name} at {n}");
        if hooked {
            assert!(
                !host.journal_left(),
                "{name} at {n} ({label}): the next job left the journal"
            );
        } else if host.journal_left() {
            host.ok(&["cutover", "--recover"]);
            assert!(!host.journal_left());
        }
        let after = host.custody().expect("owner recorded");
        assert!(!after.draining, "{name} at {n}");
        if after.owner == to {
            assert_eq!(
                host.pre().enabled.is_empty(),
                to == Owner::Native,
                "{name} at {n} ({label}): finished forward, settings agree with the owner"
            );
        } else {
            host.assert_restored(&pre, &format!("{name} at {n} ({label}) healed back"));
        }
        assert_eq!(host.rig.active(), 0, "{name} at {n}");
        println!(
            "EVIDENCE {name} step {n}: killed at {label} | the next job healed it to owner {} generation {} | granted {}",
            after.owner, after.generation, job.raw.join(",")
        );
    }
}

#[test]
fn the_next_job_heals_a_cutover_to_rigyard_that_died_at_any_step_860() {
    heal_matrix(native_start, Owner::Rigyard, "native to rigyard");
}

#[test]
fn the_next_job_heals_a_cutover_to_native_that_died_at_any_step_860() {
    heal_matrix(rigyard_start, Owner::Native, "rigyard to native");
}

#[test]
fn settled_owners_each_admit_alone_and_a_round_trip_gives_every_file_back_860() {
    let host = Host::new(2);
    let first = host.pre();
    assert_eq!(first.custody, None);
    host.ok(&["cutover", "--to", "native"]);
    let native = host.custody().unwrap();
    assert_eq!((native.owner, native.draining), (Owner::Native, false));
    assert!(host.closed());
    assert!(host.native_voice() && !host.rigyard_voice());
    host.ok(&["cutover", "--to", "rigyard"]);
    let rigyard = host.custody().unwrap();
    assert_eq!(rigyard.owner, Owner::Rigyard);
    assert!(rigyard.generation > native.generation);
    assert!(!host.closed());
    assert!(!host.native_voice() && host.rigyard_voice());
    let hooked = fs::read_to_string(host.alpha.join(".claude/settings.local.json")).unwrap();
    assert!(hooked.contains("WAVE_FACTORY_ADMIT"), "{hooked}");
    assert!(host.beta.join(".claude/settings.local.json").exists());
    host.ok(&["cutover", "--to", "native"]);
    let back = host.custody().unwrap();
    assert_eq!(back.owner, Owner::Native);
    assert!(back.generation > rigyard.generation);
    assert_eq!(
        host.files(),
        first.files,
        "settings are as they were before the first cutover"
    );
    assert!(host.pre().enabled.is_empty());
    assert_eq!(host.saved(), Vec::<String>::new());
    assert_eq!(host.rig.active(), 0);
    println!(
        "EVIDENCE round trip: generations {} {} {} | alpha {} beta {} machine {}",
        native.generation,
        rigyard.generation,
        back.generation,
        sha(first.files.alpha.as_ref().unwrap()),
        host.files().beta.map_or("none".into(), |b| sha(&b)),
        sha(&first.files.machine),
    );
}

#[test]
fn a_cutover_to_the_owner_that_already_owns_is_refused_and_changes_nothing_860() {
    let host = Host::new(2);
    host.ok(&["cutover", "--to", "native"]);
    let pre = host.pre();
    let out = host.cli(&["cutover", "--to", "native"]);
    assert!(!out.status.success());
    assert!(String::from_utf8_lossy(&out.stderr).contains("already"));
    host.assert_restored(&pre, "refused");
}

#[test]
fn twenty_clients_on_two_projects_lose_nothing_across_a_cutover_to_native_860() {
    let host = Host::new(2);
    host.ok(&["cutover", "--to", "native"]);
    host.ok(&["cutover", "--to", "rigyard"]);
    let pre = host.pre();
    let mut clients: Vec<Admit> = (0..20)
        .map(|i| {
            let root = if i % 2 == 0 { &host.alpha } else { &host.beta };
            host.rig
                .spawn(root, &format!("agent {i}"), &format!("job {i}"), "compile")
        })
        .collect();
    until("two jobs to run and the other eighteen to queue", || {
        host.rig.active() == 2 && host.rig.queued() == 18
    });
    for client in &mut clients {
        client.pump(Duration::from_millis(5));
    }
    let long: Vec<usize> = (0..20).filter(|i| clients[*i].granted).collect();
    assert_eq!(long.len(), 2);
    println!(
        "LEDGER DUMP before the cutover (20 clients, 2 admitted, 18 queued)\n{}",
        host.rig.dump()
    );
    let mut cutover = host.cli_spawn(&["cutover", "--to", "native", "--drain-wait", "60"]);
    until("the drain to start", || {
        host.custody().is_some_and(|c| c.draining)
    });
    assert!(host.closed());
    std::thread::sleep(Duration::from_millis(900));
    assert!(
        cutover.try_wait().unwrap().is_none(),
        "the cutover must wait for admitted work"
    );
    assert_eq!(
        host.rig.active(),
        2,
        "nothing new may start while it drains"
    );
    for client in &mut clients {
        if !client.granted {
            assert!(!client.is_granted(Duration::from_millis(1)));
        }
    }
    for i in &long {
        clients[*i].close();
    }
    let ended = cutover.wait().unwrap();
    assert!(ended.success());
    let mut native_grants = 0;
    for (i, client) in clients.iter_mut().enumerate() {
        if long.contains(&i) {
            assert_eq!(client.exit(), 0);
        } else {
            client.wait_granted();
            assert_eq!(client.raw.last().map(String::as_str), Some("granted"));
            assert_eq!(client.exit(), 0, "client {i}");
            native_grants += 1;
        }
    }
    assert_eq!(native_grants, 18);
    println!(
        "LEDGER DUMP after the cutover (every ticket ended, nothing held)\n{}",
        host.rig.dump()
    );
    assert_eq!(host.rig.active(), 0);
    assert_eq!(host.rig.queued(), 0);
    assert!(host.rig.ledger().check().unwrap().is_empty());
    let after = host.custody().unwrap();
    assert_eq!(after.owner, Owner::Native);
    assert!(after.generation > pre.custody.unwrap().generation);
    assert!(host.pre().enabled.is_empty());
    println!(
        "EVIDENCE 20 clients: 2 admitted before the cutover finished their jobs, 18 queued behind them were granted under the new owner, 0 stranded, ledger active {} queued {}, owner {} generation {}",
        host.rig.active(),
        host.rig.queued(),
        after.owner,
        after.generation
    );
}

#[test]
fn a_drain_that_runs_out_of_time_rolls_back_and_names_who_is_still_running_860() {
    let host = Host::new(2);
    host.ok(&["cutover", "--to", "native"]);
    host.ok(&["cutover", "--to", "rigyard"]);
    let pre = host.pre();
    let mut long = host
        .rig
        .spawn(&host.alpha, "build PA", "the long crate", "compile");
    long.wait_granted();
    let out = host.cli(&["cutover", "--to", "native", "--drain-wait", "1"]);
    assert!(!out.status.success());
    let said = String::from_utf8_lossy(&out.stderr);
    assert!(
        said.contains("drain") && said.contains("the long crate"),
        "{said}"
    );
    assert!(said.contains("rolled back"), "{said}");
    assert_eq!(host.rig.active(), 1, "the running job is left alone");
    host.assert_restored_except_active(&pre);
    let mut later = host
        .rig
        .spawn(&host.beta, "build PB", "crate two", "compile");
    later.wait_granted();
    assert_eq!(host.rig.active(), 2);
    assert_eq!(later.exit(), 0);
    assert_eq!(long.exit(), 0);
    assert_eq!(host.rig.active(), 0);
}

impl Host {
    fn assert_restored_except_active(&self, pre: &Pre) {
        assert_eq!(self.files(), pre.files);
        assert_eq!(
            self.custody().map(|c| (c.owner, c.draining)),
            Some((Owner::Rigyard, false))
        );
        assert!(!self.closed());
        assert!(!self.journal_left());
    }
}

#[test]
fn a_native_program_still_holding_a_slot_holds_up_a_cutover_to_rigyard_and_then_lets_it_through_860(
) {
    let host = Host::new(2);
    host.ok(&["cutover", "--to", "native"]);
    let pre = host.pre();
    let runtime = host.runtime_root().join("wave-factory");
    fs::create_dir_all(&runtime).unwrap();
    let slot = fs::File::create(runtime.join("slot-0.lock")).unwrap();
    slot.lock().unwrap();
    let out = host.cli(&["cutover", "--to", "rigyard", "--drain-wait", "1"]);
    assert!(!out.status.success());
    let said = String::from_utf8_lossy(&out.stderr);
    assert!(
        said.contains("native") && said.contains("rolled back"),
        "{said}"
    );
    host.assert_restored(&pre, "native holder");
    drop(slot);
    host.ok(&["cutover", "--to", "rigyard", "--drain-wait", "1"]);
    assert_eq!(host.custody().unwrap().owner, Owner::Rigyard);
}

#[test]
fn only_one_cutover_runs_at_a_time_860() {
    let host = Host::new(2);
    host.ok(&["cutover", "--to", "native"]);
    host.ok(&["cutover", "--to", "rigyard"]);
    let mut holder = host
        .rig
        .spawn(&host.alpha, "build PA", "crate one", "compile");
    holder.wait_granted();
    let mut first = host.cli_spawn(&["cutover", "--to", "native", "--drain-wait", "60"]);
    until("the drain to start", || {
        host.custody().is_some_and(|c| c.draining)
    });
    let second = host.cli(&["cutover", "--to", "native"]);
    assert!(!second.status.success());
    assert!(String::from_utf8_lossy(&second.stderr).contains("another cutover"));
    holder.close();
    assert!(first.wait().unwrap().success());
    assert_eq!(holder.exit(), 0);
}

#[test]
fn a_stale_generation_is_refused_by_number_and_the_current_one_is_admitted_860() {
    let (host, _) = rigyard_start();
    let current = host.custody().unwrap().generation;
    let stale = (current - 1).to_string();
    let mut old = host.rig.spawn_env(
        &host.alpha,
        "build PA",
        "crate old",
        "compile",
        &[("WAVE_FACTORY_ADMIT_GENERATION", &stale)],
    );
    assert_eq!(old.ends_within(LONG), Some(75));
    assert!(!old.granted);
    let note = old.notes.last().cloned().unwrap_or_default();
    assert!(
        note.contains(&format!("generation {stale}")) && note.contains(&format!("{current}")),
        "{note}"
    );
    assert_eq!(host.rig.events("SUBMIT"), 0);
    let mut same = host.rig.spawn_env(
        &host.alpha,
        "build PA",
        "crate new",
        "compile",
        &[("WAVE_FACTORY_ADMIT_GENERATION", &current.to_string())],
    );
    same.wait_granted();
    assert_eq!(host.rig.active(), 1);
    assert_eq!(same.exit(), 0);
}

#[test]
fn a_waiter_of_an_older_generation_is_fenced_and_asks_again_under_the_new_one_860() {
    let host = Host::new(1);
    host.ok(&["cutover", "--to", "native"]);
    host.ok(&["cutover", "--to", "rigyard"]);
    let before = host.custody().unwrap();
    let mut holder = host
        .rig
        .spawn(&host.alpha, "build PA", "crate one", "compile");
    holder.wait_granted();
    let mut waiter = host
        .rig
        .spawn(&host.alpha, "build PA", "crate two", "compile");
    assert!(waiter.still_waiting());
    until("the waiter to be queued", || host.rig.queued() == 1);
    let mut stale_handle = host.rig.ledger();
    let mut claimer = host.rig.ledger();
    let claimed = claimer.claim_generation(tick()).unwrap();
    for held in claimer.active().unwrap() {
        claimer.release(&held.reservation_id, tick()).unwrap();
    }
    owner::write(
        &host.rig.state(),
        &Custody {
            owner: Owner::Rigyard,
            generation: claimed,
            draining: false,
        },
    )
    .unwrap();
    assert!(claimed > before.generation);
    let attempt = Submission {
        job_id: Uuid::now_v7(),
        attempt: 1,
        who: Who {
            project: "x".into(),
            principal: "x".into(),
            agent: "x".into(),
        },
        priority: Priority::Normal,
        request: Request {
            nano_cpus: 0,
            memory_bytes: 0,
            slots: 1,
            gpus: 0,
            devices: Vec::new(),
            requires: Vec::new(),
            host: None,
        },
    };
    match stale_handle.submit(&attempt, tick()) {
        Err(Error::Fenced { adopted, current }) => {
            assert_eq!((adopted, current), (before.generation, claimed))
        }
        other => panic!("a handle of the old generation was not fenced: {other:?}"),
    }
    waiter.wait_granted();
    assert_eq!(host.rig.events("CANCEL"), 1);
    let now_held = host.rig.ledger().active().unwrap();
    assert_eq!(now_held.len(), 1);
    assert_eq!(now_held[0].host_limit.generation, claimed);
    assert_eq!(holder.exit(), 0);
    assert_eq!(waiter.exit(), 0);
    assert_eq!(host.rig.active(), 0);
    assert_eq!(host.rig.queued(), 0);
    println!(
        "EVIDENCE fenced waiter: generation {} to {claimed}, the stale reservation was released by the claim, the old ticket was cancelled, the new one was granted under the new generation, ledger active 0 queued 0",
        before.generation
    );
}

#[test]
fn a_stuck_queue_ends_with_an_explicit_error_after_the_stated_limit_and_never_with_a_bypass_860() {
    let (host, _) = rigyard_start();
    let mut one = host
        .rig
        .spawn(&host.alpha, "build PA", "crate one", "compile");
    let mut two = host
        .rig
        .spawn(&host.alpha, "build PA", "crate two", "compile");
    one.wait_granted();
    two.wait_granted();
    let mut third = host.rig.spawn_env(
        &host.alpha,
        "build PA",
        "crate three",
        "compile",
        &[("RIGYARD_WF_WAIT_SECS", "2")],
    );
    assert_eq!(third.ends_within(LONG), Some(75));
    assert!(!third.granted, "{:?}", third.raw);
    let last = third.notes.last().cloned().unwrap_or_default();
    assert!(
        last.contains("2 s") && last.contains("nothing was started"),
        "{last}"
    );
    assert_eq!(host.rig.active(), 2);
    assert_eq!(host.rig.queued(), 0);
    assert_eq!(host.rig.events("CANCEL"), 1);
    one.close();
    two.close();
    assert_eq!(one.exit(), 0);
    assert_eq!(two.exit(), 0);
    assert_eq!(host.rig.active(), 0);
}

#[test]
fn a_lost_ledger_under_rigyard_ends_with_an_explicit_error_and_never_with_a_grant_860() {
    let (host, _) = rigyard_start();
    let ledger = host.rig.state().join("ledger.sqlite");
    for extra in ["-wal", "-shm"] {
        let mut name = ledger.clone().into_os_string();
        name.push(extra);
        let _ = fs::remove_file(PathBuf::from(name));
    }
    fs::write(&ledger, b"this is not a database").unwrap();
    let mut job = host.rig.spawn_env(
        &host.alpha,
        "build PA",
        "crate tiny",
        "compile",
        &[("RIGYARD_WF_WAIT_SECS", "2")],
    );
    assert_eq!(job.ends_within(LONG), Some(75));
    assert!(!job.granted, "{:?}", job.raw);
    let last = job.notes.last().cloned().unwrap_or_default();
    assert!(
        last.contains("owns admission") && last.contains("nothing was started"),
        "{last}"
    );
}

#[test]
fn an_unreadable_owner_file_ends_with_an_explicit_error_and_status_says_so_860() {
    let (host, _) = rigyard_start();
    fs::write(owner::file(&host.rig.state()), b"{ not json").unwrap();
    let mut job = host.rig.spawn_env(
        &host.alpha,
        "build PA",
        "crate tiny",
        "compile",
        &[("RIGYARD_WF_WAIT_SECS", "2")],
    );
    assert_eq!(job.ends_within(LONG), Some(75));
    assert!(!job.granted);
    let last = job.notes.last().cloned().unwrap_or_default();
    assert!(
        last.contains("owner.json") && last.contains("nothing was started"),
        "{last}"
    );
    let status = host.ok(&["status"]);
    assert!(status.contains("owner: lost"), "{status}");
}

#[test]
fn under_a_native_owner_a_switched_on_project_is_granted_without_touching_the_ledger_860() {
    let (host, _) = rigyard_start();
    let g = host.custody().unwrap().generation;
    owner::write(
        &host.rig.state(),
        &Custody {
            owner: Owner::Native,
            generation: g,
            draining: false,
        },
    )
    .unwrap();
    let submits = host.rig.events("SUBMIT");
    let mut job = host
        .rig
        .spawn(&host.alpha, "build PA", "crate tiny", "compile");
    job.wait_granted();
    assert_eq!(job.raw, ["granted"]);
    assert_eq!(host.rig.events("SUBMIT"), submits);
    assert_eq!(job.exit(), 0);
}

#[test]
fn status_names_the_owner_the_generation_and_a_cutover_that_did_not_finish_860() {
    let (host, _) = native_start();
    let said = host.ok(&["status"]);
    assert!(said.contains("owner: native (generation "), "{said}");
    let out = host.cli_killed(&["cutover", "--to", "rigyard"], 5);
    assert!(!out.status.success());
    let said = host.ok(&["status"]);
    assert!(said.contains("cutover: "), "{said}");
}

static REAL: OnceLock<Option<(tempfile::TempDir, PathBuf)>> = OnceLock::new();

fn real_patched() -> Option<PathBuf> {
    REAL.get_or_init(|| {
        let var = |name: &str| std::env::var_os(name).map(PathBuf::from);
        let (Some(src), Some(native), Some(target)) = (
            var("RIGYARD_WF_SRC"),
            var("RIGYARD_WF_NATIVE"),
            var("RIGYARD_WF_TARGET"),
        ) else {
            assert!(
                std::env::var_os("RIGYARD_WF_REQUIRE").is_none(),
                "RIGYARD_WF_SRC, RIGYARD_WF_NATIVE and RIGYARD_WF_TARGET have to be set"
            );
            eprintln!("UNPROVEN no pinned Wave Factory source and no native build were given");
            return None;
        };
        let dir = tempfile::tempdir().unwrap();
        let bin = dir.path().join("bin/wave-factory");
        fs::create_dir_all(bin.parent().unwrap()).unwrap();
        fs::copy(&native, &bin).unwrap();
        install::install(&src, &bin, &target, &dir.path().join("state")).unwrap();
        Some((dir, bin))
    })
    .as_ref()
    .map(|(_, bin)| bin.clone())
}

struct Probed {
    native_exit: Option<i32>,
    hooked_exits: Vec<Option<i32>>,
    admits: usize,
    most_running: usize,
    started: Vec<String>,
}

impl Host {
    fn real(self, patched: &Path) -> Host {
        let bin = self.rig.dir.path().join("bin/wave-factory");
        fs::copy(patched, &bin).unwrap();
        fs::create_dir_all(self.runtime_root()).unwrap();
        fs::set_permissions(self.runtime_root(), fs::Permissions::from_mode(0o700)).unwrap();
        let record = self.rig.state().join("install.json");
        let mut json: serde_json::Value =
            serde_json::from_slice(&fs::read(&record).unwrap()).unwrap();
        json["patched_sha"] = sha_full(&fs::read(&bin).unwrap()).into();
        fs::write(&record, json.to_string()).unwrap();
        self
    }

    fn real_slot(&self, hooked: bool, label: &str, log: &Path) -> Child {
        let script = format!(
            "echo S {label} >> {log}; sleep 0.4; echo E {label} >> {log}",
            log = log.display()
        );
        let dir = self.rig.dir.path();
        let mut command = Command::new(dir.join("bin/wave-factory"));
        command
            .current_dir(&self.alpha)
            .args(["slot", "sh", "-c", &script])
            .env_clear()
            .env("PATH", std::env::var_os("PATH").unwrap_or_default())
            .env("HOME", dir)
            .env("USER", "tester")
            .env("XDG_STATE_HOME", dir.join("state"))
            .env("XDG_CONFIG_HOME", dir.join("config"))
            .env("XDG_RUNTIME_DIR", self.runtime_root())
            .env("WAVE_FACTORY_SLICE", "app-wavefactorytest.slice")
            .env("WAVE_FACTORY_PROJECT", &self.alpha)
            .env("RIGYARD_WF_WAIT_SECS", "20")
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null());
        if hooked {
            command.env("WAVE_FACTORY_ADMIT", ADMIT);
        }
        command.spawn().unwrap()
    }

    fn probe_both_doors(&self) -> Probed {
        let log = self.rig.dir.path().join("probe.log");
        let before = self.rig.events("ADMIT");
        let mut native = self.real_slot(false, "native", &log);
        let mut hooked: Vec<Child> = (1..=3)
            .map(|n| self.real_slot(true, &format!("hooked{n}"), &log))
            .collect();
        let code = |child: &mut Child| child.wait().unwrap().code();
        let native_exit = code(&mut native);
        let hooked_exits = hooked.iter_mut().map(code).collect();
        let lines: Vec<String> = fs::read_to_string(&log)
            .unwrap_or_default()
            .lines()
            .map(String::from)
            .collect();
        let (mut running, mut most_running) = (0usize, 0usize);
        for line in &lines {
            match line.chars().next() {
                Some('S') => running += 1,
                Some('E') => running = running.saturating_sub(1),
                _ => {}
            }
            most_running = most_running.max(running);
        }
        Probed {
            native_exit,
            hooked_exits,
            admits: self.rig.events("ADMIT") - before,
            most_running,
            started: lines
                .iter()
                .filter_map(|line| line.strip_prefix("S ").map(String::from))
                .collect(),
        }
    }
}

fn real_native_start(patched: &Path) -> Host {
    let host = Host::new(2).real(patched);
    host.ok(&["cutover", "--to", "native"]);
    host
}

fn real_rigyard_start(patched: &Path) -> Host {
    let host = real_native_start(patched);
    host.ok(&["cutover", "--to", "rigyard"]);
    host
}

fn real_door_matrix(start: fn(&Path) -> Host, to: &str, name: &str, patched: &Path) {
    let mut rows = 0;
    for n in 1.. {
        let host = start(patched);
        let out = host.cli_killed(&["cutover", "--to", to, "--drain-wait", "5"], n);
        if out.status.success() {
            assert!(n > 8, "{name}: only {} kill points", n - 1);
            println!(
                "EVIDENCE real {name}: {} kill points, the {n}th run finished",
                n - 1
            );
            break;
        }
        let label = killed_label(&out);
        let owner_then = host.custody();
        let closed_then = host.closed();
        let probed = host.probe_both_doors();
        let owner_after = host.custody().expect("owner recorded");
        let switched_on = switch::is_on(&host.rig.state(), &host.alpha.to_string_lossy());
        let at = format!("{name} at {n} ({label})");

        assert_eq!(probed.native_exit, Some(0), "{at}: the native door");
        assert!(probed.started.contains(&"native".to_string()), "{at}");
        assert!(
            probed
                .hooked_exits
                .iter()
                .all(|c| matches!(c, Some(0) | Some(75))),
            "{at}: {:?}",
            probed.hooked_exits
        );
        assert!(
            probed.most_running <= 2,
            "{at}: {} ran at once",
            probed.most_running
        );
        if probed.admits > 0 {
            assert_eq!(
                owner_after.owner,
                Owner::Rigyard,
                "{at}: the ledger admitted work and the owner is not Rigyard"
            );
        }
        if owner_after.owner == Owner::Native {
            assert_eq!(
                probed.admits, 0,
                "{at}: the ledger admitted under a native owner"
            );
        }
        if owner_after.owner == Owner::Rigyard && switched_on {
            let ran = probed
                .hooked_exits
                .iter()
                .filter(|c| **c == Some(0))
                .count();
            assert_eq!(
                probed.admits, ran,
                "{at}: every hooked start went through the ledger"
            );
        }
        until(&format!("{at}: the reservations to be given back"), || {
            host.rig.active() == 0
        });
        assert!(
            host.rig.ledger().check().unwrap().is_empty(),
            "{at}: ledger replay"
        );
        println!(
            "EVIDENCE real {name} step {n}: killed at {label} | owner file then {owner_then:?} closed {closed_then} | native door exit {:?} started {} | hooked exits {:?} | ledger admits {} | owner after {} generation {} | most running at once {} | ledger active 0, replay empty",
            probed.native_exit,
            probed.started.contains(&"native".to_string()),
            probed.hooked_exits,
            probed.admits,
            owner_after.owner,
            owner_after.generation,
            probed.most_running,
        );
        rows += 1;
    }
    assert!(rows > 8);
}

#[test]
fn with_the_real_binary_work_started_through_both_doors_at_every_step_of_a_cutover_to_rigyard_is_admitted_by_one_owner_860(
) {
    let Some(patched) = real_patched() else {
        return;
    };
    real_door_matrix(real_native_start, "rigyard", "native to rigyard", &patched);
}

#[test]
fn with_the_real_binary_work_started_through_both_doors_at_every_step_of_a_cutover_to_native_is_admitted_by_one_owner_860(
) {
    let Some(patched) = real_patched() else {
        return;
    };
    real_door_matrix(real_rigyard_start, "native", "rigyard to native", &patched);
}
