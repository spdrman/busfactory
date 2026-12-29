use std::fs;

use busfactory_rigyard_wf::install;

use crate::world::*;

fn steps(world: &World) -> Vec<(String, String)> {
    let mut done = Vec::new();
    for (name, args, project) in [
        ("protect alpha", vec!["machine", "protect", "."], "alpha"),
        ("protect beta", vec!["machine", "protect", "."], "beta"),
        (
            "set",
            vec!["machine", "set", "--slots", "3", "--reserve-gb", "0"],
            "alpha",
        ),
        ("status", vec!["machine"], "alpha"),
        ("doctor", vec!["doctor"], "alpha"),
        ("unprotect beta", vec!["machine", "unprotect", "."], "beta"),
        (
            "unprotect all",
            vec!["machine", "unprotect", "--all"],
            "alpha",
        ),
        ("status after", vec!["machine"], "alpha"),
    ] {
        let out = world.outcome(world.wf(project, &args));
        let text = out
            .out
            .lines()
            .filter(|l| {
                !["computer:", "used:", "ok      state folder"]
                    .iter()
                    .any(|d| l.starts_with(d))
            })
            .collect::<Vec<_>>()
            .join("\n");
        done.push((
            name.to_string(),
            format!(
                "code {:?} signal {:?} out {text:?} err {:?}",
                out.code, out.signal, out.err
            ),
        ));
    }
    done
}

#[test]
fn protect_set_status_doctor_and_unprotect_read_and_say_the_same_with_rigyard_in_place_866() {
    let Some(builds) = builds() else { return };
    let native = World::new(&builds, false, "", &[]);
    let rigyard = World::new(&builds, true, "", &[]);
    let (a, b) = (steps(&native), steps(&rigyard));
    for ((name, x), (_, y)) in a.iter().zip(b.iter()) {
        assert_eq!(x, y, "{name}: native {x} / rigyard {y}");
    }
    let codes: Vec<String> = a
        .iter()
        .map(|(n, t)| format!("{n}: {}", t.split(" signal").next().unwrap()))
        .collect();
    row(
        "L07a",
        "machine protect, machine set, status, doctor, unprotect",
        &codes.join("; "),
        &format!("{} steps, every code and line equal to native", b.len()),
        "PASS",
        "tests/compat_866/config.rs; lines that carry live memory figures (computer:, used:) are left out of the comparison",
    );
}

#[test]
fn enable_status_disable_and_uninstall_leave_the_native_files_as_they_were_866() {
    let Some(builds) = builds() else { return };
    let world = World::new(&builds, true, "slots = 3\nreserve_gb = 0", &[]);
    for name in ["alpha", "beta"] {
        let out = world.outcome(world.wf(name, &["machine", "protect", "."]));
        assert_eq!(out.code, Some(0), "{}", out.said());
    }
    let machine_before = fs::read(world.machine_toml()).unwrap();
    let settings: Vec<Vec<u8>> = ["alpha", "beta"]
        .iter()
        .map(|n| fs::read(world.path(n).join(".claude/settings.local.json")).unwrap())
        .collect();
    let cli = |args: &[&str]| world.outcome(world.tool("rigyard-wf", args));
    let on = cli(&["enable", "--all"]);
    assert_eq!(on.code, Some(0), "{}", on.said());
    let status = cli(&["status"]);
    assert_eq!(status.code, Some(0), "{}", status.said());
    assert!(status.out.contains("slots: 3"), "{}", status.out);
    assert!(status.out.contains("switched on:"), "{}", status.out);
    let off = cli(&["disable", "--all"]);
    assert_eq!(off.code, Some(0), "{}", off.said());
    let again: Vec<Vec<u8>> = ["alpha", "beta"]
        .iter()
        .map(|n| fs::read(world.path(n).join(".claude/settings.local.json")).unwrap())
        .collect();
    assert_eq!(
        settings, again,
        "settings.local.json differs after enable and disable"
    );
    assert_eq!(
        machine_before,
        fs::read(world.machine_toml()).unwrap(),
        "machine.toml changed"
    );
    let patched = install::sha256_file(&world.bin()).unwrap();
    let un = cli(&["uninstall"]);
    assert_eq!(un.code, Some(0), "{}", un.said());
    let restored = install::sha256_file(&world.bin()).unwrap();
    let native = install::sha256_file(&builds.native).unwrap();
    assert_ne!(patched, native);
    assert_eq!(restored, native, "the native binary is not back");
    assert!(!world.base.join("bin/wave-factory.unpatched").exists());
    row(
        "L07b",
        "rigyard-wf enable, status, disable and uninstall around the native commands",
        "not applicable: no Rigyard step",
        &format!("enable, status (slots 3), disable, uninstall: exit 0 each; settings.local.json of 2 projects and machine.toml byte equal before and after; native binary {} back, kept copy gone", &restored[..12]),
        "PASS",
        "tests/compat_866/config.rs. The installer itself (build from the pinned source) is RY-07 job 01a2c161-af87-754f-9c79-746632c1c433 and is not re-run here: this world carries a constructed install record",
    );
}

#[test]
fn state_and_config_follow_xdg_and_fall_back_to_the_home_folder_866() {
    let Some(builds) = builds() else { return };
    let mut said = Vec::new();
    for hooked in [false, true] {
        let world = World::with_xdg(
            &builds,
            hooked,
            false,
            "slots = 1\nreserve_gb = 0",
            &["alpha"],
        );
        assert!(!world.base.join("state").exists() && !world.base.join("config").exists());
        let seen = trace(&world, &[("alpha", 4)], "0.1");
        assert_eq!(seen.started, 4);
        assert!(seen.exits.iter().all(|c| *c == Some(0)));
        assert_eq!(
            seen.peak_log, 1,
            "slots = 1 in the home folder file was not honoured"
        );
        let ledger = world.home().join(".local/state/rigyard/wf/ledger.sqlite");
        assert_eq!(ledger.exists(), hooked);
        assert!(!world.base.join("state").exists() && !world.base.join("config").exists());
        said.push(format!(
            "machine.toml read from ~/.config/wave-factory, 4 clients peak {}, ledger at ~/.local/state/rigyard/wf: {}",
            seen.peak_log,
            ledger.exists()
        ));
    }
    row(
        "L08",
        "XDG paths: with XDG_STATE_HOME and XDG_CONFIG_HOME unset everything falls back to the home folder",
        &said[0],
        &said[1],
        "PASS",
        "tests/compat_866/config.rs; the XDG-set case is every other test of this suite",
    );
}

fn limits(text: &str) -> (String, String) {
    let find = |start: &str| {
        text.lines()
            .find(|l| l.starts_with(start))
            .unwrap_or("")
            .to_string()
    };
    (find("limit: "), find("slots: "))
}

#[test]
fn defaults_and_zero_values_of_machine_toml_mean_what_they_mean_natively_866() {
    let Some(builds) = builds() else { return };
    let world = World::new(&builds, true, "", &["alpha"]);
    let mut said = Vec::new();
    for (name, text) in [
        ("empty file", Some("")),
        (
            "zero values",
            Some("memory_gb = 0\nslots = 0\nreserve_gb = 0\n"),
        ),
        (
            "set values",
            Some("memory_gb = 3\nslots = 7\nreserve_gb = 1\n"),
        ),
        ("broken file", Some("slots = [\n")),
        ("missing file", None),
    ] {
        match text {
            Some(text) => {
                let mut full = text.to_string();
                full.push_str(&format!(
                    "[[project]]\npath = \"{}\"\n",
                    world.path("alpha").display()
                ));
                if name == "broken file" {
                    full = text.to_string();
                }
                fs::write(world.machine_toml(), full).unwrap();
            }
            None => fs::remove_file(world.machine_toml()).unwrap(),
        }
        let theirs = world.outcome(world.wf("alpha", &["machine"]));
        let mine = world.outcome(world.tool("rigyard-wf", &["status"]));
        assert_eq!(mine.code, Some(0), "{name}: {}", mine.said());
        let (their_limit, their_slots) = limits(&theirs.out);
        let (my_limit, my_slots) = limits(&mine.out);
        let reserve = mine
            .out
            .lines()
            .find_map(|l| l.strip_prefix("reserve: "))
            .unwrap_or("")
            .to_string();
        if theirs.code == Some(0) {
            assert!(
                their_limit.starts_with(&my_limit),
                "{name}: {their_limit} vs {my_limit}"
            );
            assert!(
                their_slots.starts_with(&my_slots),
                "{name}: {their_slots} vs {my_slots}"
            );
            assert!(
                theirs.out.contains(&format!("below {reserve}")),
                "{name}: {} vs {reserve}",
                theirs.out
            );
        }
        said.push(format!("{name}: wave-factory exit {:?} {their_limit} {their_slots}; rigyard {my_limit} {my_slots} reserve {reserve}", theirs.code));
    }
    row(
        "L09",
        "machine.toml defaults and zero values (0 slots is one per core, 0 memory is a share, no reserve key is the default reserve)",
        "wave-factory machine prints the limit, slots and reserve",
        &said.join(" || "),
        "PASS",
        "tests/compat_866/config.rs. Where wave-factory itself refuses the file (broken), it exits non-zero and only Rigyard's own line is recorded",
    );
}

#[test]
fn only_a_protected_project_is_admitted_and_machine_toml_gains_no_key_866() {
    let Some(builds) = builds() else { return };
    let mut said = Vec::new();
    for hooked in [false, true] {
        let world = World::new(&builds, hooked, "slots = 1\nreserve_gb = 0", &["alpha"]);
        let before = fs::read(world.machine_toml()).unwrap();
        let gate = world.base.join("gate");
        let mut holder = world
            .prog("alpha", "h1", "until", gate.to_str().unwrap())
            .spawn()
            .unwrap();
        until("the holder to run", || world.count("S h1") == 1);
        let mut beside = world.prog("gamma", "g1", "ms", "0.05").spawn().unwrap();
        until(
            "the unprotected project to run beside the full slot",
            || world.count("E g1") == 1,
        );
        assert_eq!(beside.wait().unwrap().code(), Some(0));
        let mut behind = world.prog("alpha", "a2", "ms", "0.05").spawn().unwrap();
        settle(2);
        let early = world.count("S a2");
        assert!(
            !hooked || early == 0,
            "a second client of the protected project ran beside the holder: {:?}",
            world.events()
        );
        fs::write(&gate, "").unwrap();
        assert_eq!(holder.wait().unwrap().code(), Some(0));
        assert_eq!(behind.wait().unwrap().code(), Some(0));
        let submits = world.submits();
        assert_eq!(
            fs::read(world.machine_toml()).unwrap(),
            before,
            "machine.toml was written"
        );
        said.push(format!(
            "unprotected project ran beside the full slot, protected one {}{}",
            if early == 0 {
                "waited"
            } else {
                "started beside the holder within 2 s"
            },
            if hooked {
                format!(", {submits} ledger submissions for 2 protected clients")
            } else {
                String::new()
            }
        ));
        if hooked {
            assert_eq!(submits, 2, "the unprotected project reached the ledger");
        }
    }
    row(
        "L10",
        "project scope: only projects on the protected list are admitted",
        &said[0],
        &said[1],
        "PASS",
        "tests/compat_866/config.rs only_a_protected_project_is_admitted_and_machine_toml_gains_no_key_866",
    );
}

#[test]
fn rigyard_reads_exactly_the_keys_wave_factory_defines_and_writes_none_866() {
    let Some(builds) = builds() else { return };
    let world = World::new(&builds, true, "", &[]);
    let mut said = Vec::new();
    let project = format!(
        "[[project]]\npath = \"{}\"\n",
        world.path("alpha").display()
    );
    for (key, defined) in [
        ("memory_gb = 3", true),
        ("slots = 2", true),
        ("reserve_gb = 0", true),
        ("rigyard_slots = 2", false),
        ("hard_limits = true", false),
        ("offrig = \"x\"", false),
    ] {
        fs::write(world.machine_toml(), format!("{key}\n{project}")).unwrap();
        let theirs = world.outcome(world.wf("alpha", &["machine"]));
        let mine = world.outcome(world.tool("rigyard-wf", &["status"]));
        let wrong = mine.out.contains("machine.toml is wrong");
        assert_eq!(
            theirs.code == Some(0),
            defined,
            "{key}: wave-factory exit {:?}: {}",
            theirs.code,
            theirs.err
        );
        assert_eq!(!wrong, defined, "{key}: rigyard says {}", mine.out);
        said.push(format!(
            "{key}: wave-factory exit {:?}, rigyard says wrong: {wrong}",
            theirs.code
        ));
    }
    row(
        "L19",
        "no TOML key is used that upstream does not define (upstream settings.rs: deny_unknown_fields, keys memory_gb, slots, reserve_gb, project.path)",
        "wave-factory refuses a key it does not define",
        &format!("rigyard accepts and refuses the same keys: {}", said.join("; ")),
        "PASS",
        "tests/compat_866/config.rs; machine.toml is never written by rigyard-wf (byte equality asserted in L07b and L10)",
    );
}

#[test]
fn unrelated_settings_of_the_agent_survive_protect_enable_disable_and_unprotect_866() {
    let Some(builds) = builds() else { return };
    let original = "{\n  \"permissions\": {\n    \"allow\": [\n      \"Bash(ls:*)\"\n    ]\n  },\n  \"env\": {\n    \"KEEP\": \"yes\"\n  },\n  \"hooks\": {\n    \"PreToolUse\": [\n      {\n        \"matcher\": \"Bash\",\n        \"hooks\": [\n          {\n            \"type\": \"command\",\n            \"command\": \"true\"\n          }\n        ]\n      }\n    ]\n  },\n  \"model\": \"x\"\n}\n";
    let mut finals = Vec::new();
    for hooked in [false, true] {
        let world = World::new(&builds, hooked, "slots = 2\nreserve_gb = 0", &[]);
        let file = world.path("alpha").join(".claude/settings.local.json");
        fs::create_dir_all(file.parent().unwrap()).unwrap();
        fs::write(&file, original).unwrap();
        let out = world.outcome(world.wf("alpha", &["machine", "protect", "."]));
        assert_eq!(out.code, Some(0), "{}", out.said());
        if hooked {
            let on = world.outcome(world.tool(
                "rigyard-wf",
                &["enable", "--project", world.path("alpha").to_str().unwrap()],
            ));
            assert_eq!(on.code, Some(0), "{}", on.said());
            let json: serde_json::Value =
                serde_json::from_slice(&fs::read(&file).unwrap()).unwrap();
            assert_eq!(json["permissions"]["allow"][0], "Bash(ls:*)");
            assert_eq!(json["env"]["KEEP"], "yes");
            assert_eq!(json["hooks"]["PreToolUse"][0]["matcher"], "Bash");
            assert_eq!(json["model"], "x");
            let off = world.outcome(world.tool("rigyard-wf", &["disable", "--all"]));
            assert_eq!(off.code, Some(0), "{}", off.said());
        }
        let out = world.outcome(world.wf("alpha", &["machine", "unprotect", "."]));
        assert_eq!(out.code, Some(0), "{}", out.said());
        finals.push(fs::read_to_string(&file).unwrap());
    }
    assert_eq!(
        finals[0], finals[1],
        "the settings differ after the round trip"
    );
    let same_as_original = finals[1] == original;
    row(
        "L18",
        "unrelated Claude settings (permissions, hooks, env, model) survive protect, enable, disable, unprotect",
        &format!("after protect and unprotect the file equals the original: {same_as_original}"),
        &format!("after protect, enable, disable and unprotect the file equals native's: true; equals the original: {same_as_original}; while switched on every unrelated key was intact"),
        "PASS",
        "tests/compat_866/config.rs unrelated_settings_of_the_agent_survive_protect_enable_disable_and_unprotect_866",
    );
}

#[test]
fn the_installer_refuses_a_wave_factory_that_is_not_the_pin_and_applies_only_the_first_patch_866() {
    let Some(builds) = builds() else { return };
    let world = World::new(&builds, true, "", &[]);
    let source = world.base.join("other-wf");
    fs::create_dir_all(&source).unwrap();
    world.git(&source, &["init", "--quiet"]);
    fs::write(source.join("file"), "x").unwrap();
    world.git(&source, &["add", "--all"]);
    world.git(&source, &["commit", "--quiet", "-m", "other"]);
    let target = world.base.join("bin2/wave-factory");
    let out = world.outcome(world.tool(
        "rigyard-wf",
        &[
            "install",
            "--source",
            source.to_str().unwrap(),
            "--bin",
            target.to_str().unwrap(),
        ],
    ));
    assert_ne!(out.code, Some(0), "{}", out.said());
    assert!(
        !target.exists(),
        "a binary was installed from another commit"
    );
    row(
        "S03",
        "parity is claimed for the patched build at the pin only: the installer refuses any other commit",
        "not applicable",
        &format!("install from a checkout that is not {}: exit {:?}, nothing installed, said {:?}", install::PIN, out.code, out.err),
        "PASS",
        "tests/compat_866/config.rs; RY-07 tests the same refusal and the dirty-tree refusal in install_859",
    );
    let patches =
        std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../busfactory-rigyard-wf/patch");
    let first = fs::read_to_string(patches.join("wave-factory-admit.patch")).unwrap();
    let second = fs::read_to_string(patches.join("wave-factory-queue-feed.patch")).unwrap();
    assert_eq!(install::PATCH, first);
    assert_ne!(install::PATCH, second);
    row(
        "G02",
        "named gap: rigyard-wf install applies the admission patch only, so an installed build has no viewer feed for Rigyard waiters",
        "not applicable",
        "install::PATCH is the admission patch; wave-factory-queue-feed.patch is applied by the run script of RY-12 and by this suite's script, not by the installer",
        "GAP",
        "tests/compat_866/config.rs; first named by RY-12 (#897) as its gap 1",
    );
}
