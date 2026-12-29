use crate::world::*;

struct Seen {
    started: usize,
    ended: usize,
    exits_ok: bool,
    peak_log: usize,
    peak_procs: usize,
    oom_delta: Option<u64>,
    submits: usize,
    left_held: usize,
    ledger_problems: usize,
}

fn twenty(builds: &Builds, hooked: bool) -> Seen {
    let world = World::new(
        builds,
        hooked,
        "slots = 2\nreserve_gb = 0",
        &["alpha", "beta"],
    );
    let before = oom_kills();
    let sampler = Sampler::start(world.log());
    let seen = trace(&world, &[("alpha", 10), ("beta", 10)], "0.15");
    let peak_procs = sampler.stop();
    let after = oom_kills();
    Seen {
        started: seen.started,
        ended: seen.ended,
        exits_ok: seen.exits.iter().all(|c| *c == Some(0)),
        peak_log: seen.peak_log,
        peak_procs,
        oom_delta: before.zip(after).map(|(b, a)| a - b),
        submits: world.submits(),
        left_held: {
            let mut left = world.held();
            for _ in 0..200 {
                if left == 0 {
                    break;
                }
                std::thread::sleep(std::time::Duration::from_millis(50));
                left = world.held();
            }
            left
        },
        ledger_problems: if hooked {
            world.ledger().check().unwrap().len()
        } else {
            0
        },
    }
}

fn said(seen: &Seen) -> String {
    format!(
        "20 clients on 2 projects, 2 slots: {} started, {} ended, all exit 0: {}, peak by log {}, peak real shells by /proc sampling {}, held at the end {}, ledger submits {}, ledger problems {}",
        seen.started, seen.ended, seen.exits_ok, seen.peak_log, seen.peak_procs, seen.left_held, seen.submits, seen.ledger_problems
    )
}

#[test]
fn twenty_clients_on_two_projects_never_exceed_two_slots_866() {
    let Some(builds) = builds() else { return };
    let native = twenty(&builds, false);
    let rigyard = twenty(&builds, true);
    let good = |s: &Seen| {
        s.started == 20 && s.ended == 20 && s.exits_ok && s.peak_log <= 2 && s.left_held == 0
    };
    let verdict =
        if good(&native) && good(&rigyard) && rigyard.submits == 20 && rigyard.ledger_problems == 0
        {
            "PASS"
        } else {
            "FAIL"
        };
    let first = verdict;
    say_row(
        "L02",
        "20 simultaneous clients, two protected projects, two slots: admitted concurrency never exceeds the limit",
        &said(&native),
        &said(&rigyard),
        verdict,
        "tests/compat_866/trace.rs twenty_clients_on_two_projects_never_exceed_two_slots_866",
    );
    let procs_ok = native.peak_procs <= 2 && rigyard.peak_procs <= 2 && native.peak_procs >= 1;
    say_row(
        "L04",
        "real child-process concurrency inspected during the 20 client run",
        &format!(
            "peak {} programs alive at once (limit 2)",
            native.peak_procs
        ),
        &format!(
            "peak {} programs alive at once (limit 2)",
            rigyard.peak_procs
        ),
        if procs_ok { "PASS" } else { "FAIL" },
        "same run, /proc sampled every 2 ms for shells that run the counting program",
    );
    assert!(first == "PASS" && procs_ok, "L02 or L04 failed");
    let (verdict, native_said, rigyard_said) = match (native.oom_delta, rigyard.oom_delta) {
        (Some(n), Some(r)) => (
            if n == 0 && r == 0 { "PASS" } else { "FAIL" },
            format!("host oom_kill counter moved by {n}"),
            format!("host oom_kill counter moved by {r}"),
        ),
        _ => (
            "UNPROVEN",
            "/proc/vmstat has no oom_kill line".to_string(),
            "/proc/vmstat has no oom_kill line".to_string(),
        ),
    };
    row(
        "L05",
        "OOM counters are zero for admitted work",
        &native_said,
        &rigyard_said,
        verdict,
        "host wide counter before and after the 20 client run. Attribution of a kill to one job needs a writable cgroup tree: see L06",
    );
}
