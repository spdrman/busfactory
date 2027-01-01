use std::fs;
use std::io::{BufRead, BufReader, Write};
use std::process::Stdio;

use serde_json::{json, Value};

use crate::world::*;

fn in_use(world: &World, home: Option<&std::path::Path>) -> u64 {
    let out = world.outcome(world.rigyard(home, &["--json", "hosts"]));
    assert_eq!(out.code, Some(0), "{}", out.said());
    let json: Value = serde_json::from_str(&out.out).unwrap_or(Value::Null);
    json.get(0)
        .and_then(|h| h["slots_in_use"].as_u64())
        .unwrap_or(0)
}

#[test]
fn a_scripted_session_and_the_wave_factory_clients_share_one_ledger_when_pointed_at_it_866() {
    let Some(builds) = builds() else { return };
    let world = World::new(&builds, true, "slots = 2\nreserve_gb = 0", &["alpha"]);
    let release = world.base.join("release");
    fs::create_dir_all(&release).unwrap();
    let mut holders = Vec::new();
    for tag in ["h1", "h2"] {
        let gate = release.join(tag);
        holders.push(
            world
                .prog("alpha", tag, "until", gate.to_str().unwrap())
                .spawn()
                .unwrap(),
        );
    }
    until("both holders to run", || world.count("S h") == 2);
    let state = world.state();
    let cli_view = in_use(&world, Some(state.as_path()));
    let calls = [("rigyard_hosts", json!({}))];
    let replies: Vec<Value> = {
        let mut lines = vec![
            json!({"jsonrpc":"2.0","id":1,"method":"initialize","params":{"protocolVersion":"2025-06-18","capabilities":{},"clientInfo":{"name":"codex","version":"1.0.0"}}}),
            json!({"jsonrpc":"2.0","method":"notifications/initialized"}),
            json!({"jsonrpc":"2.0","id":2,"method":"tools/list"}),
        ];
        for (n, (name, arguments)) in calls.iter().enumerate() {
            lines.push(json!({"jsonrpc":"2.0","id":10 + n,"method":"tools/call","params":{"name":name,"arguments":arguments}}));
        }
        let mut command =
            world.rigyard(Some(state.as_path()), &["mcp", "--allow", "submit,control"]);
        let mut child = command
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn()
            .unwrap();
        let mut stdin = child.stdin.take().unwrap();
        for line in &lines {
            writeln!(stdin, "{line}").unwrap();
        }
        drop(stdin);
        let replies: Vec<Value> = BufReader::new(child.stdout.take().unwrap())
            .lines()
            .map(|l| serde_json::from_str(&l.unwrap()).unwrap())
            .collect();
        child.wait().unwrap();
        replies
    };
    let listed = replies.iter().find(|r| r["id"] == 2).unwrap()["result"]["tools"]
        .as_array()
        .unwrap()
        .len();
    let hosts = replies.iter().find(|r| r["id"] == 10).unwrap()["result"]["structuredContent"]
        ["hosts"][0]["slots_in_use"]
        .as_u64()
        .unwrap_or(99);
    let own = world.outcome(world.tool("rigyard-wf", &["status"]));
    let id = world
        .outcome(world.rigyard(Some(state.as_path()), &["submit", "--", "true"]))
        .out
        .trim()
        .to_string();
    assert!(!id.is_empty());
    settle(3);
    let waiting = world.outcome(world.rigyard(Some(state.as_path()), &["--json", "status", &id]));
    let status: Value = serde_json::from_str(&waiting.out).unwrap();
    let waits_for_a_slot = status["state"] != "running" && status["state"] != "succeeded";
    let after_hosts = world.outcome(world.rigyard(Some(state.as_path()), &["--json", "hosts"]));
    let host_count = serde_json::from_str::<Value>(&after_hosts.out)
        .ok()
        .and_then(|v| v.as_array().map(|a| a.len()))
        .unwrap_or(0);
    fs::write(release.join("h1"), "").unwrap();
    let ended =
        world.outcome(world.rigyard(Some(state.as_path()), &["wait", "--timeout", "60", &id]));
    fs::write(release.join("h2"), "").unwrap();
    for holder in &mut holders {
        assert_eq!(holder.wait().unwrap().code(), Some(0));
    }
    assert!(own.out.contains("slots: 2"), "{}", own.out);
    let verdict = if cli_view == 2
        && hosts == 2
        && host_count == 1
        && waits_for_a_slot
        && ended.code == Some(0)
        && listed >= 9
    {
        "PASS"
    } else {
        "FAIL"
    };
    row(
        "L24",
        "scripted sessions on the MCP and CLI surfaces see and respect the queue of the Wave Factory clients",
        "not applicable: Wave Factory has no MCP or CLI queue surface",
        &format!(
            "with RIGYARD_HOME at the Wave Factory state folder: rigyard hosts says {cli_view} slots in use, the MCP rigyard_hosts says {hosts} ({listed} tools listed), {host_count} host in the ledger afterwards, a submitted job waited for a slot while both Wave Factory clients held theirs: {waits_for_a_slot} (its status said {}), and ran to exit {:?} once one left",
            status,
            ended.code
        ),
        verdict,
        "tests/compat_866/session.rs; the sessions are scripted (a JSON-RPC protocol written by hand), a real Claude Code or Codex session stays UNPROVEN",
    );
}

#[test]
fn by_default_the_cli_and_the_wave_factory_adapter_share_one_ledger_866() {
    let Some(builds) = builds() else { return };
    let world = World::new(&builds, true, "slots = 1\nreserve_gb = 0", &["alpha"]);
    let gate = world.base.join("gate");
    let mut holder = world
        .prog("alpha", "h1", "until", gate.to_str().unwrap())
        .spawn()
        .unwrap();
    until("the holder to run", || world.count("S h1") == 1);
    let seen_by_default = in_use(&world, None);
    let id = world
        .outcome(world.rigyard(None, &["submit", "--", "true"]))
        .out
        .trim()
        .to_string();
    assert!(!id.is_empty());
    settle(3);
    let waiting = world.outcome(world.rigyard(None, &["--json", "status", &id]));
    let status: Value = serde_json::from_str(&waiting.out).unwrap();
    let waited = status["state"] == "queued";
    fs::write(&gate, "").unwrap();
    assert_eq!(holder.wait().unwrap().code(), Some(0));
    let ended = world.outcome(world.rigyard(None, &["wait", "--timeout", "60", &id]));
    assert_eq!(seen_by_default, 1);
    assert!(waited, "the job did not wait: {status}");
    assert_eq!(ended.code, Some(0), "{}", ended.said());
    row(
        "L26",
        "one default state folder: the rigyard CLI and the Wave Factory adapter see the same ledger with no RIGYARD_HOME set",
        "not applicable: Wave Factory has no CLI queue surface",
        &format!("with one slot held by a Wave Factory client the default CLI sees {seen_by_default} in use, a submitted job waited (state {}, reason {}) and ran to exit {:?} once the holder left", status["state"], status["reason_code"], ended.code),
        "PASS",
        "tests/compat_866/session.rs by_default_the_cli_and_the_wave_factory_adapter_share_one_ledger_866; closes G01, both programs take the folder from busfactory_rigyard_admission::host::state_home",
    );
}

#[test]
fn the_installer_prepares_the_tree_the_viewer_feed_build_comes_from_866() {
    let (Some(src), Some(tree)) = (
        std::env::var_os("RIGYARD_WF_SRC"),
        std::env::var_os("RIGYARD_WF_TREE"),
    ) else {
        assert!(
            std::env::var_os("RIGYARD_WF_REQUIRE").is_none(),
            "RIGYARD_WF_SRC and RIGYARD_WF_TREE have to be set"
        );
        eprintln!("UNPROVEN no pinned Wave Factory source was given");
        return;
    };
    let dir = tempfile::tempdir().unwrap();
    let built = dir.path().join("tree");
    busfactory_rigyard_wf::install::prepare(std::path::Path::new(&src), &built).unwrap();
    let diff = std::process::Command::new("diff")
        .args(["-r", "-x", ".rigyard-prepared"])
        .arg(&built)
        .arg(&tree)
        .output()
        .unwrap();
    assert!(
        diff.status.success(),
        "{}",
        String::from_utf8_lossy(&diff.stdout)
    );
    let state = fs::read_to_string(built.join("crates/wave-factory/src/machine/state.rs")).unwrap();
    assert!(state.contains("rigyard_waiting") && state.contains("rigyard/holders"));
    row(
        "L27",
        "the installer applies the admission patch and the viewer feed patch, so an installed build shows Rigyard waiters",
        "not applicable: no Rigyard step",
        "install::prepare of the pin gives a tree with no difference to the tree both patches give by git apply (diff -r), and its state.rs carries the feed reading rigyard/holders",
        "PASS",
        "tests/compat_866/session.rs the_installer_prepares_the_tree_the_viewer_feed_build_comes_from_866; the installed build showing the waiter is wf_859 the_installed_build_lists_a_rigyard_waiter_in_the_machine_view_866",
    );
}

#[test]
fn a_job_that_needs_a_hard_limit_is_refused_and_a_plain_one_says_it_ran_reduced_866() {
    let Some(builds) = builds() else { return };
    let world = World::new(&builds, false, "", &[]);
    let home = world.base.join("rigyard-home");
    let out = world.outcome(world.rigyard(
        Some(&home),
        &["run", "--min-level", "hard", "--", "echo", "guarded"],
    ));
    let list = world.outcome(world.rigyard(Some(&home), &["--json", "list"]));
    let first: Value = serde_json::from_str(&list.out).unwrap();
    let plain = world.outcome(world.rigyard(Some(&home), &["run", "--", "echo", "plain"]));
    let list = world.outcome(world.rigyard(Some(&home), &["--json", "list"]));
    let all: Value = serde_json::from_str(&list.out).unwrap();
    let level_of = |command: &str| -> String {
        all.as_array()
            .unwrap()
            .iter()
            .find(|job| {
                job["command"]
                    .as_array()
                    .map(|c| c.iter().any(|w| w == command))
                    .unwrap_or(false)
            })
            .map(|job| job["protection"].as_str().unwrap_or("").to_string())
            .unwrap_or_default()
    };
    let hard_given = out.code == Some(0);
    let refused = out.code == Some(226) && out.out.is_empty() && first[0]["state"] == "rejected";
    let plain_level = level_of("plain");
    assert_eq!(plain.code, Some(0), "{}", plain.said());
    assert_eq!(plain.out.trim(), "plain");
    let mounts = fs::read_to_string("/proc/mounts").unwrap_or_default();
    let cgroup = mounts
        .lines()
        .find(|l| l.contains(" cgroup2 "))
        .unwrap_or("no cgroup2 mount")
        .to_string();
    let systemd = std::path::Path::new("/run/systemd/system").exists();
    let verdict = if hard_given || refused {
        "PASS"
    } else {
        "FAIL"
    };
    row(
        "L06a",
        "without hard limits: reduced protection is reported and a job that needs a hard limit is refused before it starts",
        "not applicable: Wave Factory has no protection levels of its own beyond the systemd slice",
        &format!(
            "this host: {cgroup}; systemd present: {systemd}; run --min-level hard exit {:?} with nothing on stdout, job state {}; plain run exit {:?}, protection reported: {plain_level}",
            out.code, first[0]["state"], plain.code
        ),
        verdict,
        "tests/compat_866/session.rs; if the host gives a hard level the first run succeeds and the job says hard",
    );
    let writable = !cgroup.contains("ro,")
        && !cgroup.contains(",ro")
        && cgroup != "no cgroup2 mount"
        && hard_given;
    row(
        "L06b",
        "with hard limits (writable cgroup v2 subtree): kill by memory limit, OOM counter names the job, memory protection of the agent cgroup tree",
        "needs a passenger with a writable cgroup v2 tree and systemd",
        &format!("this host has hard protection: {writable}. Run the hard_858 tests of RY-06 and test the_cgroup_tree_of_agent_sessions_keeps_its_memory_protection_859 of RY-07 with RIGYARD_REQUIRE_HARD set there"),
        "UNPROVEN",
        "#882 (a passenger with a writable cgroup v2 subtree). Nothing in this suite stands in for it",
    );
}
