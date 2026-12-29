use std::fs;
use std::process::Child;

use crate::world::*;

fn tags(events: &[String], from: usize) -> Vec<String> {
    events[from..]
        .iter()
        .map(|l| l.replace("S ", "start ").replace("E ", "end "))
        .collect()
}

#[test]
fn after_a_reduction_to_one_slot_nothing_starts_until_the_running_count_is_below_one_866() {
    let Some(builds) = builds() else { return };
    let mut seen = Vec::new();
    for hooked in [false, true] {
        for by_command in [true, false] {
            seen.push((hooked, by_command, {
                let world = World::new(
                    &builds,
                    hooked,
                    "slots = 2\nreserve_gb = 0",
                    &["alpha", "beta"],
                );
                let release = world.base.join("release");
                fs::create_dir_all(&release).unwrap();
                let mut holders: Vec<Child> = Vec::new();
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
                let mut waiters: Vec<Child> = Vec::new();
                for n in 0..4 {
                    let project = if n % 2 == 0 { "alpha" } else { "beta" };
                    waiters.push(
                        world
                            .prog(project, &format!("w{n}"), "ms", "0.1")
                            .spawn()
                            .unwrap(),
                    );
                }
                settle(2);
                assert_eq!(world.count("S w"), 0, "a waiter started beside two holders");
                if by_command {
                    let out = world.outcome(world.wf("alpha", &["machine", "set", "--slots", "1"]));
                    assert_eq!(out.code, Some(0), "{}", out.said());
                } else {
                    world.write_machine("slots = 1\nreserve_gb = 0", &["alpha", "beta"]);
                }
                settle(4);
                let early = world.count("S w");
                assert!(
                    !hooked || early == 0,
                    "rigyard let a waiter start after the limit went to one, with two running"
                );
                fs::write(release.join("h1"), "").unwrap();
                until("the first holder to end", || world.count("E h1") == 1);
                settle(4);
                let one_running = world.count("S w") - early;
                assert!(
                    !hooked || one_running == 0,
                    "rigyard let a waiter start with one running and the limit at one: {:?}",
                    world.events()
                );
                let mark = world.events().len();
                fs::write(release.join("h2"), "").unwrap();
                until("every waiter to end", || world.count("E w") == 4);
                for child in holders.iter_mut().chain(waiters.iter_mut()) {
                    assert_eq!(child.wait().unwrap().code(), Some(0));
                }
                let events = world.events();
                let after = &events[mark..];
                let most = peak(
                    after
                        .iter()
                        .filter(|l| !l.contains(" h"))
                        .cloned()
                        .collect::<Vec<_>>()
                        .as_slice(),
                );
                (early, one_running, most, tags(&events, 0).join(","))
            }));
        }
    }
    let said = |hooked: bool| {
        seen.iter()
            .filter(|(h, _, _)| *h == hooked)
            .map(|(_, by_command, (early, one, most, order))| {
                format!(
                    "{}: starts with two running {early}, starts with one running {one}, peak after the reduction {most}, order {order}",
                    if *by_command {
                        "machine set"
                    } else {
                        "hand edit"
                    }
                )
            })
            .collect::<Vec<_>>()
            .join("; ")
    };
    let verdict = if seen
        .iter()
        .filter(|(hooked, _, _)| *hooked)
        .all(|(_, _, (early, one, most, _))| *early == 0 && *one == 0 && *most <= 1)
    {
        "PASS"
    } else {
        "FAIL"
    };
    row(
        "L03",
        "reduce to one slot: no new start until the running count is below one",
        &said(false),
        &said(true),
        verdict,
        "tests/compat_866/reduce.rs: 2 holders and 4 waiters, limit lowered by machine set and by hand edit, observation windows of 2 and 4 s with no start, then holders released one at a time",
    );
}

#[test]
fn a_raised_limit_lets_a_waiting_client_in_without_anybody_leaving_866() {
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
        let mut waiter = world.prog("alpha", "w1", "ms", "0.05").spawn().unwrap();
        settle(2);
        assert_eq!(world.count("S w1"), 0);
        let out = world.outcome(world.wf("alpha", &["machine", "set", "--slots", "2"]));
        assert_eq!(out.code, Some(0), "{}", out.said());
        until("the waiter to start under the raised limit", || {
            world.count("E w1") == 1
        });
        assert_eq!(world.count("E h1"), 0, "the holder was still there");
        fs::write(&gate, "").unwrap();
        assert_eq!(holder.wait().unwrap().code(), Some(0));
        assert_eq!(waiter.wait().unwrap().code(), Some(0));
        said.push(format!(
            "waiter ran while the holder still held its slot, order {}",
            tags(&world.events(), 0).join(",")
        ));
    }
    row(
        "L11",
        "live edit of slots with a client waiting takes effect without a restart",
        &said[0],
        &said[1],
        "PASS",
        "tests/compat_866/reduce.rs a_raised_limit_lets_a_waiting_client_in_without_anybody_leaving_866",
    );
}
