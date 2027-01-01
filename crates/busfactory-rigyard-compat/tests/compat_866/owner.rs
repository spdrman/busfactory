use std::fs;
use std::process::Child;

use serde_json::Value;

use crate::world::*;

fn cli(world: &World, args: &[&str]) -> Outcome {
    world.outcome(world.tool("rigyard-wf", args))
}

fn owner(world: &World) -> (String, u64) {
    let text = fs::read_to_string(world.state().join("owner.json")).unwrap();
    let json: Value = serde_json::from_str(&text).unwrap();
    (
        json["owner"].as_str().unwrap().to_lowercase(),
        json["generation"].as_u64().unwrap(),
    )
}

fn files(world: &World) -> Vec<Vec<u8>> {
    let mut all: Vec<Vec<u8>> = ["alpha", "beta"]
        .iter()
        .map(|n| fs::read(world.path(n).join(".claude/settings.local.json")).unwrap_or_default())
        .collect();
    all.push(fs::read(world.machine_toml()).unwrap());
    all
}

#[test]
fn one_owner_at_a_time_with_a_generation_a_drain_a_fence_a_degraded_mode_and_a_rollback_866() {
    let Some(builds) = builds() else { return };
    let world = World::new(
        &builds,
        true,
        "slots = 2\nreserve_gb = 0",
        &["alpha", "beta"],
    );
    let to_rigyard = cli(
        &world,
        &["cutover", "--to", "rigyard", "--drain-wait", "30"],
    );
    assert_eq!(to_rigyard.code, Some(0), "{}", to_rigyard.said());
    let (first_owner, first) = owner(&world);
    assert_eq!(first_owner, "rigyard");

    let submits = world.submits();
    let mut stale = world.wf("alpha", &["slot", "true"]);
    stale.env("WAVE_FACTORY_ADMIT_GENERATION", (first + 5).to_string());
    let fenced = world.outcome(stale);
    assert_eq!(fenced.code, Some(75), "{}", fenced.said());
    assert_eq!(world.submits(), submits, "a stale generation made a ticket");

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
    let mut drain = world
        .tool(
            "rigyard-wf",
            &["cutover", "--to", "native", "--drain-wait", "60"],
        )
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .spawn()
        .unwrap();
    until("the owner file to say draining", || {
        fs::read_to_string(world.state().join("owner.json"))
            .map(|t| t.contains("\"draining\":true") || t.contains("\"draining\": true"))
            .unwrap_or(false)
    });
    let mut waiters: Vec<Child> = (0..3)
        .map(|n| {
            world
                .prog("beta", &format!("w{n}"), "ms", "0.05")
                .spawn()
                .unwrap()
        })
        .collect();
    settle(3);
    let started_while_draining = world.count("S w");
    assert_eq!(
        started_while_draining, 0,
        "a client started while the cutover was draining"
    );
    for tag in ["h1", "h2"] {
        fs::write(release.join(tag), "").unwrap();
    }
    assert_eq!(drain.wait().unwrap().code(), Some(0));
    for child in holders.iter_mut().chain(waiters.iter_mut()) {
        assert_eq!(child.wait().unwrap().code(), Some(0));
    }
    let (second_owner, second) = owner(&world);
    assert_eq!(second_owner, "native");
    assert!(
        second > first,
        "the generation did not go up: {first} then {second}"
    );
    assert_eq!(world.count("S w"), 3);
    let submits_native = world.submits();
    let out = world.outcome(world.wf("alpha", &["slot", "true"]));
    assert_eq!(out.code, Some(0));
    assert_eq!(
        world.submits(),
        submits_native,
        "the ledger was touched under a native owner"
    );

    let back = cli(
        &world,
        &["cutover", "--to", "rigyard", "--drain-wait", "30"],
    );
    assert_eq!(back.code, Some(0), "{}", back.said());
    let (_, third) = owner(&world);
    assert!(third > second);
    let ledger = world.state().join("ledger.sqlite");
    let aside = world.state().join("ledger.sqlite.aside");
    fs::rename(&ledger, &aside).unwrap();
    fs::create_dir(&ledger).unwrap();
    let mut degraded = world.wf(
        "alpha",
        &[
            "slot",
            "sh",
            world.base.join("ry14-prog.sh").to_str().unwrap(),
            "d1",
            "ms",
            "0.01",
        ],
    );
    degraded.env("RIGYARD_WF_WAIT_SECS", "3");
    let refused = world.outcome(degraded);
    assert_eq!(refused.code, Some(75), "{}", refused.said());
    assert_eq!(
        world.count("S d1"),
        0,
        "a program started with the ledger unusable"
    );
    fs::remove_dir(&ledger).unwrap();
    fs::rename(&aside, &ledger).unwrap();
    let again = world.outcome(world.wf("alpha", &["slot", "true"]));
    assert_eq!(again.code, Some(0), "{}", again.said());

    let before_cutover = files(&world);
    let hand = cli(&world, &["cutover", "--to", "native", "--drain-wait", "30"]);
    assert_eq!(hand.code, Some(0), "{}", hand.said());
    assert_ne!(files(&world), before_cutover, "the cutover changed no file");
    let after_native = files(&world);
    let undone = cli(&world, &["cutover", "--rollback"]);
    assert_eq!(undone.code, Some(0), "{}", undone.said());
    assert_eq!(
        files(&world),
        after_native,
        "a rollback with no cutover under way changed a file: {}",
        undone.said()
    );
    let round = cli(
        &world,
        &["cutover", "--to", "rigyard", "--drain-wait", "30"],
    );
    assert_eq!(round.code, Some(0), "{}", round.said());
    let after_round = files(&world);
    for (n, (x, y)) in before_cutover.iter().zip(after_round.iter()).enumerate() {
        assert_eq!(
            String::from_utf8_lossy(x),
            String::from_utf8_lossy(y),
            "file {n} (0 alpha settings, 1 beta settings, 2 machine.toml) differs after the round trip"
        );
    }
    let (restored_owner, _) = owner(&world);
    assert_eq!(restored_owner, "rigyard");
    assert!(world.ledger().check().unwrap().is_empty());
    row(
        "L21",
        "host-wide owner generation, drain, fencing, degraded mode, recoverable rollback",
        "native owner: a client is granted at once and the ledger is not touched (submissions unchanged at the check)",
        &format!(
            "generation {first} then {second} then {third}; a request under a wrong generation ended 75 and made no ticket; with 2 running, a cutover to native drained, 3 new clients waited ({started_while_draining} started in 3 s of watching) and ran after it; a ledger that cannot be opened ended a job with 75 and started nothing; the job ran again once it was back; a rollback with no cutover under way changed nothing (said: {:?}); a round trip to native and back put 2 settings files and machine.toml back byte for byte; ledger check empty"
        , undone.out.trim()),
        "PASS",
        "tests/compat_866/owner.rs; RY-08 (#898) walks every kill point of the cutover, this is the same ladder with real Wave Factory clients. A rollback of a cutover that has finished is a no-op (the journal is gone): the byte for byte check is the round trip",
    );
}
