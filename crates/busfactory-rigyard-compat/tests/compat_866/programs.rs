use std::fs;
use std::path::Path;
use std::process::{Command, Stdio};

use crate::world::*;

fn both<T>(builds: &Builds, settings: &str, run: impl Fn(&World) -> T) -> (T, T) {
    let native = run(&World::new(builds, false, settings, &["alpha", "beta"]));
    let rigyard = run(&World::new(builds, true, settings, &["alpha", "beta"]));
    (native, rigyard)
}

#[test]
fn identical_inputs_end_the_same_way_offline_and_without_offrig_866() {
    let Some(builds) = builds() else { return };
    let list = [
        "cargo build -q",
        "cargo test -q",
        "cargo test -q --test it -- --ignored fails",
        "cargo run -q",
        "cargo build -q --manifest-path withbuild/Cargo.toml",
        "cargo build -q --release",
        "echo plain; exit 3",
        "sh -c 'kill -ABRT $$'",
    ];
    let (native, rigyard) = both(&builds, "slots = 2\nreserve_gb = 0", |world| {
        let done: Vec<(String, String)> = list
            .iter()
            .map(|line| {
                (
                    line.to_string(),
                    world.outcome(world.shell("alpha", line)).said(),
                )
            })
            .collect();
        (
            done,
            world.calls(),
            world.held(),
            if world.hooked { world.submits() } else { 0 },
        )
    });
    assert_eq!(native.0.len(), list.len());
    let same = native.0 == rigyard.0;
    for ((line, a), (_, b)) in native.0.iter().zip(rigyard.0.iter()) {
        assert_eq!(a, b, "{line}");
    }
    let verdict = if same
        && native.1.is_empty()
        && rigyard.1.is_empty()
        && native.2 == 0
        && rigyard.2 == 0
        && rigyard.3 > 0
    {
        "PASS"
    } else {
        "FAIL"
    };
    row(
        "L01",
        "identical inputs, offline, no Offrig: exit code, signal, stdout and stderr equal",
        &format!("{} commands, {} calls to offrig, ssh or docker, {} slots held at the end", native.0.len(), native.1.len(), native.2),
        &format!("{} commands equal to native, {} calls to offrig, ssh or docker, {} slots held at the end, {} ledger submissions", rigyard.0.len(), rigyard.1.len(), rigyard.2, rigyard.3),
        verdict,
        "tests/compat_866/programs.rs identical_inputs_end_the_same_way_offline_and_without_offrig_866; stub offrig, ssh and docker on PATH record every call; CARGO_NET_OFFLINE=true",
    );
}

#[test]
fn test_records_of_a_wave_are_the_same_through_rigyard_866() {
    let Some(builds) = builds() else { return };
    let (native, rigyard) = both(&builds, "slots = 2\nreserve_gb = 0", |world| {
        let mut command = world.shell("alpha", "cargo test -q");
        command.env("WAVE_FACTORY_WAVE", WAVE);
        let out = world.outcome(command);
        assert_eq!(out.code, Some(0), "{}", out.said());
        {
            fn walk(at: &Path, out: &mut Vec<String>) {
                for entry in fs::read_dir(at).into_iter().flatten().flatten() {
                    let path = entry.path();
                    if path.is_dir() {
                        walk(&path, out);
                    } else if path.ends_with(
                        Path::new(WAVE)
                            .join("tests")
                            .join(path.file_name().unwrap()),
                    ) {
                        let Ok(json) =
                            serde_json::from_slice::<serde_json::Value>(&fs::read(&path).unwrap())
                        else {
                            continue;
                        };
                        let names: Vec<String> = json["tests"]
                            .as_array()
                            .map(|all| {
                                all.iter()
                                    .map(|t| {
                                        format!(
                                            "{}={}",
                                            t["name"].as_str().unwrap_or(""),
                                            t["outcome"].as_str().unwrap_or("")
                                        )
                                    })
                                    .collect()
                            })
                            .unwrap_or_default();
                        out.push(format!(
                            "{} {} passed {} failed {} ignored {} {}",
                            json["package"],
                            json["target"],
                            json["passed"],
                            json["failed"],
                            json["ignored"],
                            names.join(",")
                        ));
                    }
                }
            }
            let mut out = Vec::new();
            walk(&world.base.join("state"), &mut out);
            out.sort();
            out
        }
    });
    let verdict = if native == rigyard && !native.is_empty() {
        "PASS"
    } else {
        "FAIL"
    };
    row(
        "L12",
        "nextest timing records: the record of each test program kept in a slot",
        &format!("{} records: {}", native.len(), native.join(" ; ")),
        &format!("{} records: {}", rigyard.len(), rigyard.join(" ; ")),
        verdict,
        "tests/compat_866/programs.rs test_records_of_a_wave_are_the_same_through_rigyard_866. cargo nextest itself is not on the passenger: the records come from cargo test, which is the same code path (testlog, NEXTEST unset)",
    );
}

#[test]
fn a_custom_runner_and_sccache_are_called_as_often_as_natively_866() {
    let Some(builds) = builds() else { return };
    let (native, rigyard) = both(&builds, "slots = 2\nreserve_gb = 0", |world| {
        let probe = Command::new("rustc").arg("-vV").output().unwrap();
        let triple = String::from_utf8_lossy(&probe.stdout)
            .lines()
            .find_map(|l| l.strip_prefix("host: "))
            .unwrap()
            .to_string();
        let config = world.path("alpha").join(".cargo");
        fs::create_dir_all(&config).unwrap();
        fs::write(
            config.join("config.toml"),
            format!(
                "[target.{triple}]\nrunner = [\"{}\"]\n",
                world.base.join("ry14-runner.sh").display()
            ),
        )
        .unwrap();
        let tested = world.outcome(world.shell("alpha", "cargo test -q"));
        let runner_calls = world.count("R");
        let _ = fs::remove_file(world.log());
        fs::remove_dir_all(&config).unwrap();
        let mut build = world.shell("alpha", "cargo build -q --target-dir ../cache-target");
        build.env("RUSTC_WRAPPER", "sccache");
        let built = world.outcome(build);
        (tested.said(), runner_calls, built.said(), world.count("C"))
    });
    let runner_ok = native.0 == rigyard.0 && native.1 == rigyard.1 && native.1 >= 2;
    let cache_ok = native.2 == rigyard.2 && native.3 == rigyard.3 && native.3 >= 1;
    row(
        "L13",
        "custom runners (target runner in cargo config) are still called, once per test program",
        &format!("runner called {} times, outcome equal below", native.1),
        &format!(
            "runner called {} times, outcome equal to native: {}",
            rigyard.1,
            native.0 == rigyard.0
        ),
        if runner_ok { "PASS" } else { "FAIL" },
        "tests/compat_866/programs.rs, a stub runner script that records each call",
    );
    row(
        "L14",
        "sccache (RUSTC_WRAPPER) is still called, as often as natively",
        &format!("wrapper called {} times", native.3),
        &format!("wrapper called {} times, outcome equal to native: {}", rigyard.3, native.2 == rigyard.2),
        if cache_ok { "PASS" } else { "FAIL" },
        "tests/compat_866/programs.rs, a stub sccache on PATH that records each call and execs the compiler",
    );
}

#[test]
fn doctests_end_the_same_way_and_go_through_admission_866() {
    let Some(builds) = builds() else { return };
    let (native, rigyard) = both(&builds, "slots = 2\nreserve_gb = 0", |world| {
        let before = if world.hooked { world.submits() } else { 0 };
        let out = world.outcome(world.shell("alpha", "cargo test -q --doc"));
        (
            out.said(),
            out.out.contains("1 passed"),
            if world.hooked {
                world.submits() - before
            } else {
                0
            },
        )
    });
    let verdict = if native.0 == rigyard.0 && native.1 && rigyard.1 && rigyard.2 >= 1 {
        "PASS"
    } else {
        "FAIL"
    };
    row(
        "L15",
        "doctests",
        &format!("1 doctest passed: {}", native.1),
        &format!(
            "1 doctest passed: {}, outcome equal to native: {}, {} ledger submissions",
            rigyard.1,
            native.0 == rigyard.0,
            rigyard.2
        ),
        verdict,
        "tests/compat_866/programs.rs doctests_end_the_same_way_and_go_through_admission_866",
    );
}

#[test]
fn a_native_build_script_holds_the_same_slots_as_natively_866() {
    let Some(builds) = builds() else { return };
    let (native, rigyard) = both(&builds, "slots = 1\nreserve_gb = 0", |world| {
        let gate = world.base.join("gate-build");
        let mut build = world.shell(
            "alpha",
            "cargo build -q --manifest-path withbuild/Cargo.toml",
        );
        build
            .env("RY14_BUILD_GATE", &gate)
            .stdout(Stdio::null())
            .stderr(Stdio::null());
        let mut build = build.spawn().unwrap();
        until("the build script to run", || world.count("B start") == 1);
        let mut other = world.prog("beta", "b2", "ms", "0.05").spawn().unwrap();
        settle(3);
        let started_beside = world.count("S b2") == 1;
        fs::write(&gate, "").unwrap();
        assert_eq!(build.wait().unwrap().code(), Some(0));
        assert_eq!(other.wait().unwrap().code(), Some(0));
        !started_beside
    });
    row(
        "L16",
        "native build scripts (build.rs programs)",
        &format!("a client started beside a running build script with one slot: {}", !native),
        &format!("a client started beside a running build script with one slot: {}", !rigyard),
        if native == rigyard { "PASS" } else { "FAIL" },
        "tests/compat_866/programs.rs. Parity with native, which does not slot the build script program either (U03 of RY-02): a named gap in both, not a Rigyard difference",
    );
}

#[test]
fn a_long_lived_cargo_process_holds_no_slot_and_blocks_nobody_866() {
    let Some(builds) = builds() else { return };
    let (native, rigyard) = both(&builds, "slots = 1\nreserve_gb = 0", |world| {
        let gate = world.base.join("gate-run");
        let mut run = world.shell("alpha", "cargo run -q");
        run.env("RY14_GATE", &gate)
            .stdout(Stdio::piped())
            .stderr(Stdio::null());
        let run = run.spawn().unwrap();
        until("the program of cargo run to be up", || {
            world.count("U up") == 1
        });
        let held_during = world.held();
        let mut other = world.prog("beta", "o1", "ms", "0.05").spawn().unwrap();
        until("another client to finish beside it", || {
            world.count("E o1") == 1
        });
        assert_eq!(other.wait().unwrap().code(), Some(0));
        fs::write(&gate, "").unwrap();
        let out = run.wait_with_output().unwrap();
        (
            held_during,
            out.status.code(),
            String::from_utf8_lossy(&out.stdout).trim().to_string(),
        )
    });
    let verdict =
        if native == rigyard && native.0 == 0 && native.1 == Some(0) && native.2 == "hello" {
            "PASS"
        } else {
            "FAIL"
        };
    row(
        "L17",
        "long-lived Cargo processes (cargo run that stays up)",
        &format!("{} slots held while it ran, another client finished beside it, then exit {:?} {:?}", native.0, native.1, native.2),
        &format!("{} slots held while it ran, another client finished beside it, then exit {:?} {:?}", rigyard.0, rigyard.1, rigyard.2),
        verdict,
        "tests/compat_866/programs.rs a_long_lived_cargo_process_holds_no_slot_and_blocks_nobody_866",
    );
}

#[test]
fn a_command_that_is_not_a_cargo_program_is_not_queued_in_either_world_866() {
    let Some(builds) = builds() else { return };
    let (native, rigyard) = both(&builds, "slots = 1\nreserve_gb = 0", |world| {
        let gate = world.base.join("gate-hold");
        let mut holder = world
            .prog("alpha", "h1", "until", gate.to_str().unwrap())
            .spawn()
            .unwrap();
        until("the holder to run", || world.count("S h1") == 1);
        let script = world.base.join("ry14-prog.sh");
        let line = format!("sh {} g1 ms 0.05", script.display());
        let out = world.outcome(world.shell("beta", &line));
        let beside = world.count("E g1") == 1 && world.count("E h1") == 0;
        fs::write(&gate, "").unwrap();
        assert_eq!(holder.wait().unwrap().code(), Some(0));
        (out.code, beside)
    });
    row(
        "L22",
        "paths the patch cannot cover: a plain command in a protected shell is not queued (named gap, same as native)",
        &format!("exit {:?}, ran beside a full slot: {}", native.0, native.1),
        &format!("exit {:?}, ran beside a full slot: {}", rigyard.0, rigyard.1),
        if native == rigyard && native.1 { "PASS" } else { "FAIL" },
        "tests/compat_866/programs.rs. Admission is per compiler or test program, never per command (RY-02 B01 and S-D). Listed as a gap in docs/rigyard/ry-14/supported.md",
    );
}
