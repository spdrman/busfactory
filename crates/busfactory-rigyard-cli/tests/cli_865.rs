mod common;

use std::fs;
use std::process::{Command, Stdio};
use std::thread::sleep;
use std::time::{Duration, Instant};

use busfactory_rigyard_journal::schema::{
    Artifacts, DispatchIntent, Evidence, Outcome, Target, TargetKind, UnknownReason, Usage,
};
use busfactory_rigyard_journal::Journal;
use common::*;
use serde_json::json;
use uuid::Uuid;

fn hold_unknown(rig: &Rig, id: &str) {
    let mut journal = Journal::open(&rig.dir("state").join("journal.sqlite")).unwrap();
    let attempt = Uuid::now_v7();
    journal
        .record_intent(
            id.parse().unwrap(),
            attempt,
            &DispatchIntent {
                recorded_ms: 1,
                target: Target {
                    kind: TargetKind::Local,
                    name: "local".into(),
                    arch: None,
                    id: None,
                },
                reservation_id: None,
                host_limit: None,
            },
        )
        .unwrap();
    journal
        .close(
            attempt,
            2,
            &Evidence {
                started_ms: None,
                ended_ms: None,
                outcome: Outcome::unknown(UnknownReason::ClientLost),
                usage: Usage::default(),
                artifacts: Artifacts::default(),
                logs: Vec::new(),
            },
        )
        .unwrap();
}

#[test]
fn the_version_names_the_product_865() {
    let rig = Rig::new();
    let text = rig.ok(&["--version"]);
    assert!(text.starts_with("rigyard "), "{text}");
    assert!(text.trim_end().ends_with("(busfactory)"), "{text}");
}

#[test]
fn hosts_lists_the_local_machine_once_it_has_been_probed_865() {
    let rig = Rig::new();
    assert_eq!(rig.json(&["hosts"]), json!([]));
    rig.ok(&["hosts", "probe"]);
    let hosts = rig.json(&["hosts"]);
    let hosts = hosts.as_array().unwrap();
    assert_eq!(hosts.len(), 1, "{hosts:?}");
    assert_eq!(hosts[0]["aliases"], json!(["local"]));
    assert_eq!(hosts[0]["cpus_total"], "4 CPUs");
    assert_eq!(hosts[0]["memory_total"], "8 GiB");
    assert_eq!(hosts[0]["slots_in_use"], 0);
    rig.ok(&["hosts", "limit", "local", "--slots", "1"]);
    assert_eq!(rig.json(&["hosts"])[0]["slots_limit"], 1);
}

#[test]
fn the_host_id_is_the_first_machine_id_that_is_not_empty_865() {
    let rig = Rig::new();
    rig.ok(&["hosts", "probe"]);
    let expected = [
        "/etc/machine-id",
        "/var/lib/dbus/machine-id",
        "/proc/sys/kernel/hostname",
    ]
    .iter()
    .filter_map(|file| std::fs::read_to_string(file).ok())
    .map(|text| text.trim().to_string())
    .find(|text| !text.is_empty())
    .unwrap_or_else(|| "local".to_string());
    assert_eq!(rig.json(&["hosts"])[0]["host_id"], expected.as_str());
}

#[test]
fn output_and_exit_code_of_a_run_are_the_commands_own_865() {
    let rig = Rig::new();
    let program = "echo out-line; echo err-line >&2; exit 3";
    let direct = Command::new("sh").args(["-c", program]).output().unwrap();
    let wrapped = rig.run(&["run", "--", "sh", "-c", program]);
    assert_eq!(wrapped.stdout, direct.stdout, "{}", dump(&wrapped));
    assert_eq!(wrapped.stderr, direct.stderr, "{}", dump(&wrapped));
    assert_eq!(code_of(&wrapped), 3);
    let view = rig.json(&["list"]);
    assert_eq!(view[0]["state"], "command_failed");
    assert_eq!(view[0]["exit_code"], 3);
}

#[test]
fn a_command_ended_by_a_signal_exits_128_plus_the_signal_865() {
    let rig = Rig::new();
    let wrapped = rig.run(&["run", "--", "sh", "-c", "kill -9 $$"]);
    let direct = Command::new("sh")
        .args(["-c", "kill -9 $$"])
        .output()
        .unwrap();
    assert_eq!(code_of(&wrapped), code_of(&direct), "{}", dump(&wrapped));
    assert_eq!(code_of(&wrapped), 137);
    let view = rig.json(&["list"]);
    assert_eq!(view[0]["state"], "command_failed");
    assert_eq!(view[0]["signal"], 9);
}

#[test]
fn submit_prints_only_the_id_and_the_job_finishes_with_a_receipt_865() {
    let rig = Rig::new();
    let id = rig.submit(&["--project", "fixture"], &["sh", "-c", "echo hi"]);
    assert!(Uuid::parse_str(&id).is_ok(), "{id:?}");
    let view = rig.until(&id, "succeeded");
    assert_eq!(view["exit_code"], 0);
    assert_eq!(view["attempts"], 1);
    assert_eq!(view["project"], "fixture");
    assert_eq!(view["protection"], "reduced");
    assert_eq!(view["host"], "local");
    assert_eq!(rig.ok(&["logs", &id]), "hi\n");
    let text = rig.ok(&["status", &id]);
    assert!(text.contains("state: succeeded"), "{text}");
    assert!(text.contains("protection: reduced"), "{text}");
    assert_eq!(rig.json(&["hosts"])[0]["slots_in_use"], 0);
}

#[test]
fn a_job_waits_with_a_reason_that_is_printed_and_listed_865() {
    let rig = Rig::new();
    rig.slots(1);
    let first = rig.submit(&[], &["sleep", "30"]);
    rig.until(&first, "running");
    let waiting = rig
        .command(&["run", "--", "echo", "b"])
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    let end = Instant::now() + Duration::from_secs(60);
    let second = loop {
        if let Some(job) = rig.find(&["echo", "b"]) {
            if job["reason_code"] == "slots_full" {
                break job;
            }
        }
        assert!(Instant::now() < end, "the second job never showed a reason");
        sleep(Duration::from_millis(25));
    };
    assert_eq!(second["state"], "queued");
    assert_eq!(second["reason"], "waiting for a slot, 1 of 1 in use");
    let queue = rig.json(&["queue"]);
    assert_eq!(queue["counts"]["running"], 1);
    assert_eq!(queue["counts"]["queued"], 1);
    assert_eq!(queue["hosts"][0]["slots_in_use"], 1);
    let text = rig.ok(&["queue"]);
    assert!(text.contains("waiting for a slot, 1 of 1 in use"), "{text}");
    rig.ok(&["cancel", &first]);
    let out = waiting.wait_with_output().unwrap();
    assert_eq!(out.stdout, b"b\n", "{}", dump(&out));
    assert_eq!(code_of(&out), 0, "{}", dump(&out));
    let stderr = String::from_utf8(out.stderr).unwrap();
    assert!(
        stderr.contains("waiting for a slot, 1 of 1 in use"),
        "{stderr}"
    );
}

#[test]
fn a_request_no_host_can_meet_is_refused_with_the_constraint_named_865() {
    let rig = Rig::new();
    let out = rig.run(&["run", "--memory", "64GiB", "--", "echo", "x"]);
    assert_eq!(code_of(&out), 222, "{}", dump(&out));
    assert!(out.stdout.is_empty());
    let stderr = String::from_utf8(out.stderr).unwrap();
    assert!(stderr.contains("needs 64 GiB"), "{stderr}");
    let view = rig.json(&["list"]);
    assert_eq!(view[0]["state"], "refused");
    assert!(view[0]["refusals"][0]
        .as_str()
        .unwrap()
        .contains("needs 64 GiB"));
    assert_eq!(
        rig.json(&["list", "--state", "refused"])
            .as_array()
            .unwrap()
            .len(),
        1
    );
    assert_eq!(
        rig.json(&["list", "--state", "queued"])
            .as_array()
            .unwrap()
            .len(),
        0
    );
}

#[test]
fn cancel_takes_a_queued_job_out_of_the_queue_865() {
    let rig = Rig::new();
    rig.slots(1);
    let first = rig.submit(&[], &["sleep", "30"]);
    rig.until(&first, "running");
    let second = rig.submit(&["--no-driver"], &["echo", "never"]);
    assert_eq!(rig.json(&["status", &second])["state"], "queued");
    rig.ok(&["cancel", &second]);
    let view = rig.json(&["status", &second]);
    assert_eq!(view["state"], "cancelled");
    assert_eq!(view["attempts"], 0);
    assert_eq!(rig.json(&["queue"])["counts"]["queued"], 0);
    assert_eq!(rig.json(&["status", &first])["state"], "running");
}

#[test]
fn cancel_ends_a_running_job_frees_its_slot_and_exits_the_driver_with_223_865() {
    let rig = Rig::new();
    let driver = rig
        .command(&["run", "--", "sleep", "30"])
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .unwrap();
    let end = Instant::now() + Duration::from_secs(60);
    let id = loop {
        if let Some(job) = rig.find(&["sleep", "30"]) {
            if job["state"] == "running" {
                break job["job_id"].as_str().unwrap().to_owned();
            }
        }
        assert!(Instant::now() < end, "never running");
        sleep(Duration::from_millis(25));
    };
    rig.ok(&["cancel", &id]);
    let out = driver.wait_with_output().unwrap();
    assert_eq!(code_of(&out), 223);
    let view = rig.json(&["status", &id]);
    assert_eq!(view["state"], "cancelled");
    assert_eq!(view["cancel_requested"], true);
    assert_eq!(rig.json(&["hosts"])[0]["slots_in_use"], 0);
}

#[test]
fn retry_is_a_new_job_with_the_same_command_865() {
    let rig = Rig::new();
    let first = rig.submit(&[], &["sh", "-c", "exit 3"]);
    rig.until(&first, "command_failed");
    let second = rig.ok(&["retry", &first]).trim().to_owned();
    assert_ne!(first, second);
    let view = rig.until(&second, "command_failed");
    assert_eq!(view["retry_of"], first);
    assert_eq!(view["command"], json!(["sh", "-c", "exit 3"]));
    assert_eq!(rig.json(&["status", &first])["attempts"], 1);
    let running = rig.submit(&[], &["sleep", "30"]);
    rig.until(&running, "running");
    let out = rig.run(&["retry", &running]);
    assert_eq!(code_of(&out), 220, "{}", dump(&out));
}

#[test]
fn an_unknown_outcome_is_never_retried_without_an_acknowledgement_865() {
    let rig = Rig::new();
    let id = rig.submit(&["--no-driver"], &["echo", "maybe"]);
    hold_unknown(&rig, &id);
    let view = rig.json(&["status", &id]);
    assert_eq!(view["state"], "unknown");
    let out = rig.run(&["retry", &id]);
    assert_eq!(code_of(&out), 228, "{}", dump(&out));
    assert!(String::from_utf8_lossy(&out.stderr).contains("may already have had effects"));
    assert_eq!(rig.json(&["list"]).as_array().unwrap().len(), 1);
    let again = rig.ok(&["retry", "--acknowledge-unknown", "--no-driver", &id]);
    let new = again.trim();
    assert_ne!(new, id);
    let fresh = rig.json(&["status", new]);
    assert_eq!(fresh["state"], "queued");
    assert_eq!(fresh["retry_of"], id);
    assert_eq!(rig.json(&["status", &id])["state"], "unknown");
    assert_eq!(rig.json(&["report"])["held"], 1);
    let waited = rig.run(&["wait", &id]);
    assert_eq!(code_of(&waited), 227);
}

#[test]
fn wait_returns_the_exit_code_and_gives_up_with_232_865() {
    let rig = Rig::new();
    let failing = rig.submit(&[], &["sh", "-c", "exit 3"]);
    assert_eq!(code_of(&rig.run(&["wait", &failing])), 3);
    let ok = rig.submit(&[], &["true"]);
    assert_eq!(code_of(&rig.run(&["wait", &ok])), 0);
    let long = rig.submit(&[], &["sleep", "30"]);
    rig.until(&long, "running");
    let out = rig.run(&["wait", "--timeout", "0", &long]);
    assert_eq!(code_of(&out), 232, "{}", dump(&out));
    assert_eq!(rig.json(&["status", &long])["state"], "running");
}

#[test]
fn a_queue_timeout_cancels_a_waiting_run_with_224_865() {
    let rig = Rig::new();
    rig.slots(1);
    let first = rig.submit(&[], &["sleep", "30"]);
    rig.until(&first, "running");
    let out = rig.run(&["run", "--queue-timeout", "0", "--", "echo", "late"]);
    assert_eq!(code_of(&out), 224, "{}", dump(&out));
    assert!(out.stdout.is_empty());
    assert_eq!(rig.find(&["echo", "late"]).unwrap()["state"], "cancelled");
}

#[test]
fn a_job_that_needs_hard_limits_is_refused_or_runs_hard_never_quietly_reduced_865() {
    let rig = Rig::new();
    let out = rig.run(&["run", "--min-level", "hard", "--", "echo", "guarded"]);
    let view = rig.json(&["list"]);
    if code_of(&out) == 0 {
        assert_eq!(view[0]["protection"], "hard", "{view}");
    } else {
        assert_eq!(code_of(&out), 226, "{}", dump(&out));
        assert!(out.stdout.is_empty());
        assert_eq!(view[0]["state"], "rejected");
        assert!(
            view[0]["detail"].as_str().unwrap().contains("hard"),
            "{view}"
        );
        assert_eq!(rig.json(&["hosts"])[0]["slots_in_use"], 0);
    }
}

#[test]
fn ids_resolve_by_a_unique_prefix_and_say_so_when_they_do_not_865() {
    let rig = Rig::new();
    let a = rig.submit(&["--no-driver"], &["echo", "a"]);
    let b = rig.submit(&["--no-driver"], &["echo", "b"]);
    let shorter = &a[..a.len() - 1];
    assert_eq!(rig.json(&["status", shorter])["job_id"], a);
    assert_eq!(rig.json(&["status", &b[b.len() - 8..]])["job_id"], b);
    let ambiguous = rig.run(&["status", &a[..8]]);
    assert_eq!(code_of(&ambiguous), 220, "{}", dump(&ambiguous));
    assert!(String::from_utf8_lossy(&ambiguous.stderr).contains("more than one"));
    let none = rig.run(&["status", "ffffffff-ffff"]);
    assert_eq!(code_of(&none), 230);
    let list = rig.json(&["list"]);
    assert_eq!(list[0]["job_id"], b);
    assert_eq!(list[1]["job_id"], a);
}

#[test]
fn the_old_depot_names_still_answer_with_one_line_of_warning_865() {
    let rig = Rig::new();
    rig.submit(&["--no-driver"], &["echo", "a"]);
    let new = rig.run(&["list"]);
    let old = rig.run(&["passengers"]);
    assert_eq!(new.stdout, old.stdout);
    assert!(new.stderr.is_empty());
    let warning = String::from_utf8(old.stderr).unwrap();
    assert_eq!(warning.lines().count(), 1, "{warning}");
    assert!(
        warning.contains("passengers") && warning.contains("list"),
        "{warning}"
    );
    rig.ok(&["hosts", "probe"]);
    let hosts = rig.run(&["hosts"]);
    let buses = rig.run(&["buses"]);
    assert_eq!(hosts.stdout, buses.stdout);
    assert!(String::from_utf8_lossy(&buses.stderr).contains("buses"));
}

#[test]
fn a_clean_state_passes_doctor_and_every_check_is_named_865() {
    let rig = Rig::new();
    let out = rig.run(&["doctor"]);
    assert_eq!(code_of(&out), 0, "{}", dump(&out));
    let checks = rig.json(&["doctor"]);
    let names: Vec<&str> = checks
        .as_array()
        .unwrap()
        .iter()
        .map(|c| c["name"].as_str().unwrap())
        .collect();
    for want in [
        "state",
        "launcher",
        "command_word",
        "competing_wrappers",
        "route",
    ] {
        assert!(names.contains(&want), "{names:?}");
    }
    assert!(checks
        .as_array()
        .unwrap()
        .iter()
        .all(|c| c["level"] != "fail"));
}

#[test]
fn doctor_reports_another_rigyard_earlier_on_path_and_stays_quiet_otherwise_865() {
    let mut rig = Rig::new();
    let stub = rig.dir("stub");
    script(&stub, "rigyard", "echo 'rigyard-py 1.2.3'\n");
    let ours = rigyard().parent().unwrap().to_path_buf();

    rig.path = format!("{}:{}:{}", stub.display(), ours.display(), SYSTEM_PATH);
    let out = rig.run(&["doctor"]);
    assert_eq!(code_of(&out), 231, "{}", dump(&out));
    let text = String::from_utf8_lossy(&out.stdout);
    assert!(text.contains("another `rigyard`"), "{text}");
    assert!(
        text.contains(&stub.join("rigyard").display().to_string()),
        "{text}"
    );
    assert!(text.contains("rigyard-py 1.2.3"), "{text}");

    rig.path = format!("{}:{}", ours.display(), SYSTEM_PATH);
    let clean = rig.run(&["doctor"]);
    assert_eq!(code_of(&clean), 0, "{}", dump(&clean));
    assert!(!String::from_utf8_lossy(&clean.stdout).contains("another `rigyard`"));

    rig.path = format!("{}:{}:{}", ours.display(), stub.display(), SYSTEM_PATH);
    let after = rig.run(&["doctor"]);
    assert_eq!(code_of(&after), 0, "{}", dump(&after));

    rig.path = format!("{}:{}", stub.display(), SYSTEM_PATH);
    let not_on_path = rig.run(&["doctor"]);
    assert_eq!(code_of(&not_on_path), 231, "{}", dump(&not_on_path));
}

#[test]
fn no_model_key_is_read_or_needed_anywhere_865() {
    let rig = Rig::new();
    let out = rig.run(&["run", "--", "sh", "-c", "env"]);
    assert_eq!(code_of(&out), 0, "{}", dump(&out));
    let env = String::from_utf8_lossy(&out.stdout);
    assert!(!env.contains("API_KEY"), "{env}");
    assert!(env.contains("RIGYARD_JOB="), "{env}");
    let src = concat!(env!("CARGO_MANIFEST_DIR"), "/src");
    let mut seen = 0;
    for entry in fs::read_dir(src).unwrap() {
        let text = fs::read_to_string(entry.unwrap().path()).unwrap();
        seen += 1;
        for word in ["API_KEY", "api_key", "ANTHROPIC", "OPENAI", "Bearer"] {
            assert!(!text.contains(word), "{word} in the sources");
        }
    }
    assert!(seen >= 8, "{seen} source files");
}

#[test]
fn a_second_driver_never_starts_a_job_that_has_started_865() {
    let rig = Rig::new();
    let id = rig.submit(&[], &["true"]);
    rig.until(&id, "succeeded");
    let out = rig.run(&["drive", &id]);
    assert_eq!(code_of(&out), 220, "{}", dump(&out));
    assert_eq!(rig.json(&["status", &id])["attempts"], 1);
}

#[test]
fn audit_and_report_count_what_happened_865() {
    let rig = Rig::new();
    let id = rig.submit(&[], &["true"]);
    rig.until(&id, "succeeded");
    let report = rig.json(&["report"]);
    assert_eq!(report["jobs"], 1);
    assert_eq!(report["attempts"], 1);
    assert_eq!(report["receipts"], 1);
    assert_eq!(report["by_class"]["succeeded"], 1);
    let audit = rig.ok(&["audit"]);
    let kinds: Vec<&str> = audit
        .lines()
        .filter_map(|l| l.split_whitespace().nth(2))
        .collect();
    let at = |k: &str| {
        kinds
            .iter()
            .position(|x| *x == k)
            .unwrap_or_else(|| panic!("{k} in {audit}"))
    };
    assert!(at("SUBMIT") < at("ADMIT"));
    assert!(at("ADMIT") < at("RELEASE"));
}
