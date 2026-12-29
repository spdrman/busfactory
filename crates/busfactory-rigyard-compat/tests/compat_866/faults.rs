use std::fs;
use std::process::Command;

use crate::world::*;

fn kill(pid: &str) {
    let _ = Command::new("kill").args(["-KILL", pid]).status();
}

#[test]
fn a_stuck_queue_ends_with_a_bounded_refusal_where_native_starts_beside_the_holder_866() {
    let Some(builds) = builds() else { return };
    let mut said = Vec::new();
    for hooked in [false, true] {
        let world = World::new(&builds, hooked, "slots = 1\nreserve_gb = 0", &["alpha"]);
        let gate = world.base.join("gate");
        let mut holder = world
            .prog("alpha", "h1", "until", gate.to_str().unwrap())
            .spawn()
            .unwrap();
        until("the holder to run", || world.count("S h1") == 1);
        let script = world.base.join("ry14-prog.sh");
        let mut waiter = world.wf(
            "alpha",
            &["slot", "sh", script.to_str().unwrap(), "w1", "ms", "0.05"],
        );
        waiter.env("RIGYARD_WF_WAIT_SECS", "3");
        let waiter = std::thread::spawn({
            let mut command = waiter;
            command.stdout(std::process::Stdio::null());
            move || command.output().unwrap()
        });
        if hooked {
            let out = waiter.join().unwrap();
            let said_err = String::from_utf8_lossy(&out.stderr).to_string();
            assert_eq!(out.status.code(), Some(75), "{said_err}");
            assert!(said_err.contains("nothing was started"), "{said_err}");
            assert_eq!(world.count("S w1"), 0);
            assert_eq!(peak(&world.events()), 1);
            assert_eq!(world.ledger().active().unwrap().len(), 1);
            said.push(
                "waiter ended 75 after the 3 s limit, nothing started, ticket cancelled, peak 1"
                    .to_string(),
            );
        } else {
            let mut beside = false;
            let end = std::time::Instant::now() + std::time::Duration::from_secs(60);
            while std::time::Instant::now() < end {
                if world.count("S w1") == 1 {
                    beside = true;
                    break;
                }
                std::thread::sleep(std::time::Duration::from_millis(100));
            }
            said.push(format!("with one slot held and nobody using CPU the waiter started beside the holder (native standstill escape): {beside}, peak {}", peak(&world.events())));
            fs::write(&gate, "").unwrap();
            let _ = waiter.join();
        }
        fs::write(&gate, "").unwrap();
        assert_eq!(holder.wait().unwrap().code(), Some(0));
    }
    row(
        "L20",
        "unsafe deadlock escape replaced by bounded progress",
        &said[0],
        &said[1],
        "PASS",
        "tests/compat_866/faults.rs; the native escape is the standstill rule of the pin (queue.rs), the Rigyard bound is RIGYARD_WF_WAIT_SECS (900 by default, 3 here)",
    );
}

#[test]
fn killed_holders_and_killed_clients_give_their_places_back_866() {
    let Some(builds) = builds() else { return };
    let mut said = Vec::new();
    for hooked in [false, true] {
        let world = World::new(&builds, hooked, "slots = 1\nreserve_gb = 0", &["alpha"]);
        let gate = world.base.join("gate");
        let mut holder = world
            .prog("alpha", "h1", "until", gate.to_str().unwrap())
            .spawn()
            .unwrap();
        until("the holder to run", || world.count("S h1") == 1);
        let mut waiters: Vec<_> = (0..3)
            .map(|n| {
                world
                    .prog("alpha", &format!("w{n}"), "until", gate.to_str().unwrap())
                    .spawn()
                    .unwrap()
            })
            .collect();
        settle(2);
        assert_eq!(world.count("S w"), 0);
        let pid_file = world.base.join("pid-h1");
        until("the program to write its pid", || {
            fs::read_to_string(&pid_file)
                .map(|t| !t.trim().is_empty())
                .unwrap_or(false)
        });
        kill(fs::read_to_string(&pid_file).unwrap().trim());
        holder.kill().unwrap();
        holder.wait().unwrap();
        until("a waiter to take the freed place", || {
            world.count("S w") == 1
        });
        settle(2);
        assert_eq!(
            world.count("S w"),
            1,
            "two waiters started on one freed place"
        );
        let first = (0..3usize)
            .find(|n| world.events().contains(&format!("S w{n}")))
            .unwrap();
        let (a, b) = match first {
            0 => (1, 2),
            1 => (0, 2),
            _ => (0, 1),
        };
        for n in [a, b] {
            waiters[n].kill().unwrap();
            waiters[n].wait().unwrap();
        }
        fs::write(&gate, "").unwrap();
        waiters[first].wait().unwrap();
        until("the places to be free", || world.held() == 0);
        let after = world.outcome(world.wf("alpha", &["slot", "true"]));
        assert_eq!(after.code, Some(0), "{}", after.said());
        let problems = if hooked {
            world.ledger().check().unwrap().len()
        } else {
            0
        };
        assert_eq!(problems, 0);
        said.push(format!("holder killed for good: exactly 1 of 3 waiters took the place; 2 killed waiters left nothing behind; held 0; a new client ran at once; ledger problems {problems}"));
    }
    row(
        "L25a",
        "fault recovery: kill a holder, kill waiting clients",
        &said[0],
        &said[1],
        "PASS",
        "tests/compat_866/faults.rs killed_holders_and_killed_clients_give_their_places_back_866",
    );
}

#[test]
fn a_full_disk_stops_a_rigyard_owned_start_and_never_lets_it_run_unmanaged_866() {
    let Some(builds) = builds() else { return };
    let mut said = Vec::new();
    for hooked in [false, true] {
        let world = World::new(&builds, hooked, "slots = 1\nreserve_gb = 0", &["alpha"]);
        if hooked {
            let cut = world.outcome(world.tool(
                "rigyard-wf",
                &["cutover", "--to", "rigyard", "--drain-wait", "30"],
            ));
            assert_eq!(cut.code, Some(0), "{}", cut.said());
            let warm = world.outcome(world.wf("alpha", &["slot", "true"]));
            assert_eq!(warm.code, Some(0));
        }
        let script = world.base.join("ry14-prog.sh");
        let mut command = Command::new("sh");
        command
            .current_dir(world.path("alpha"))
            .arg("-c")
            .arg("trap '' XFSZ; ulimit -f 1; exec \"$@\"")
            .arg("sh")
            .arg(world.bin())
            .args(["slot", "sh", script.to_str().unwrap(), "f1", "ms", "0.01"]);
        world.prepare(&mut command);
        command
            .env("WAVE_FACTORY_PROJECT", world.path("alpha"))
            .env("RIGYARD_WF_WAIT_SECS", "3");
        if hooked {
            command.env("WAVE_FACTORY_ADMIT", bin("rigyard-wf-admit"));
        }
        let out = world.outcome(command);
        let ran = world.count("S f1") == 1;
        if hooked {
            assert_eq!(out.code, Some(75), "{}", out.said());
            assert!(!ran, "a program started with the ledger unwritable");
        }
        said.push(format!(
            "write limit of one block: exit {:?}, program ran: {ran}",
            out.code
        ));
    }
    row(
        "L25c",
        "fault recovery: fill the disk",
        &said[0],
        &said[1],
        "PASS",
        "tests/compat_866/faults.rs, ulimit -f 1 with SIGXFSZ ignored stands in for a full disk (no mount is possible in a passenger). Under a Rigyard owner the job is refused, never started unmanaged",
    );
}

#[test]
fn losing_the_runtime_directory_never_lets_a_rigyard_owned_queue_exceed_its_limit_866() {
    let Some(builds) = builds() else { return };
    let mut said = Vec::new();
    for hooked in [false, true] {
        let world = World::new(&builds, hooked, "slots = 1\nreserve_gb = 0", &["alpha"]);
        let gate = world.base.join("gate");
        let mut holder = world
            .prog("alpha", "h1", "until", gate.to_str().unwrap())
            .spawn()
            .unwrap();
        until("the holder to run", || world.count("S h1") == 1);
        fs::remove_dir_all(world.runtime()).unwrap();
        let mut later: Vec<_> = (2..4)
            .map(|n| {
                world
                    .prog("alpha", &format!("w{n}"), "ms", "0.2")
                    .spawn()
                    .unwrap()
            })
            .collect();
        settle(3);
        let beside = world
            .events()
            .iter()
            .filter(|l| l.starts_with("S w"))
            .count();
        fs::write(&gate, "").unwrap();
        assert_eq!(holder.wait().unwrap().code(), Some(0));
        let codes: Vec<Option<i32>> = later
            .iter_mut()
            .map(|child| child.wait().unwrap().code())
            .collect();
        let most = peak(&world.events());
        if hooked {
            assert_eq!(
                beside, 0,
                "a client started beside the holder after the runtime folder was lost"
            );
            assert_eq!(most, 1);
            assert!(codes.iter().all(|c| *c == Some(0)), "{codes:?}");
        }
        said.push(format!("runtime folder removed under a running holder: {beside} clients started beside it, overall peak {most}, exits {codes:?}"));
    }
    row(
        "L25d",
        "fault recovery: lose the runtime directory",
        &said[0],
        &said[1],
        "PASS",
        "tests/compat_866/faults.rs; natively the lock files are gone and a new arrival may start beside the holder, which is recorded, not asserted. Under Rigyard the ledger sits in the state folder and holds the limit",
    );
}

#[test]
fn a_cutover_killed_half_way_is_finished_or_undone_by_recover_866() {
    let Some(builds) = builds() else { return };
    let mut said = Vec::new();
    for point in [5, 8] {
        let world = World::new(
            &builds,
            true,
            "slots = 2\nreserve_gb = 0",
            &["alpha", "beta"],
        );
        let mut killed = world.tool(
            "rigyard-wf",
            &["cutover", "--to", "rigyard", "--drain-wait", "30"],
        );
        killed.env("RIGYARD_WF_KILL_AT", point.to_string());
        let out = world.outcome(killed);
        assert_ne!(
            out.code,
            Some(0),
            "the cutover was not stopped: {}",
            out.said()
        );
        let mid = world.outcome(world.tool("rigyard-wf", &["status"]));
        assert!(mid.out.contains("cutover:"), "{}", mid.out);
        let recovered = world.outcome(world.tool("rigyard-wf", &["cutover", "--recover"]));
        assert_eq!(recovered.code, Some(0), "{}", recovered.said());
        let done = world.outcome(world.tool("rigyard-wf", &["status"]));
        assert!(!done.out.contains("cutover:"), "{}", done.out);
        let owner = done
            .out
            .lines()
            .find(|l| l.starts_with("owner:"))
            .unwrap_or("")
            .to_string();
        let forward = owner.contains("rigyard");
        assert!(
            forward || owner.contains("native"),
            "kill point {point}: {}",
            done.out
        );
        let ran = world.outcome(world.wf("alpha", &["slot", "true"]));
        assert_eq!(ran.code, Some(0), "kill point {point}: {}", ran.said());
        assert!(world.ledger().check().unwrap().is_empty());
        said.push(format!(
            "killed at step {point} (exit {:?}), status named the unfinished cutover, --recover went {}, status then said {owner:?}, a client ran",
            out.code,
            if forward { "forward" } else { "back" }
        ));
    }
    row(
        "L25b",
        "fault recovery: kill the coordinator (the cutover process, the only long-lived coordinator in local mode)",
        "not applicable: native has no coordinator",
        &said.join("; "),
        "PASS",
        "tests/compat_866/faults.rs; the full ladder of kill points is RY-08's, this is two of its kill points",
    );
}
