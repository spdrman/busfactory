use busfactory_depot_core::lab_host::{
    choose, cpuset, lab_needs, Candidate, Exclusion, HostPolicy, HostProbe,
};

const GIB: u64 = 1 << 30;

fn policy(name: &str, privileged_lab: bool, excluded: Option<(&str, Option<&str>)>) -> HostPolicy {
    HostPolicy {
        name: name.into(),
        class: "nas".into(),
        privileged_lab,
        excluded: excluded.map(|(reason, until)| Exclusion {
            reason: reason.into(),
            until: until.map(String::from),
        }),
    }
}

fn probe(arch: &str, cpus: std::ops::Range<u32>, mem_gib: u64) -> Result<HostProbe, String> {
    Ok(HostProbe {
        arch: arch.into(),
        free_cpus: cpus.collect(),
        free_memory_bytes: mem_gib * GIB,
    })
}

fn candidate(p: HostPolicy, probe: Result<HostProbe, String>) -> Candidate {
    Candidate { policy: p, probe }
}

#[test]
fn the_lab_declares_what_it_needs_in_one_place() {
    let needs = lab_needs();
    assert_eq!(needs.arch, "amd64");
    assert!(needs.privileged);
    assert_eq!(needs.cpu_groups.iter().sum::<u32>(), 6);
    assert_eq!(needs.memory_bytes, 6 * GIB);
    assert!(needs.tmpfs_bytes > 0);
    assert!(needs.run_minutes > 0);
}

#[test]
fn cpu_sets_collapse_runs() {
    assert_eq!(cpuset(&[22, 23]), "22-23");
    assert_eq!(cpuset(&[1, 2, 3, 7, 9, 10]), "1-3,7,9-10");
    assert_eq!(cpuset(&[5]), "5");
    assert_eq!(cpuset(&[]), "");
}

#[test]
fn a_fitting_host_is_chosen_with_cpu_sets_from_what_is_free() {
    let candidates = [candidate(
        policy("HIGARA", true, None),
        probe("amd64", 0..12, 16),
    )];
    let choice = choose(&lab_needs(), &candidates, "2026-12-22", false).unwrap();
    assert_eq!(choice.host, "HIGARA");
    assert_eq!(choice.cpu_sets, ["6-7", "8-11"]);
    assert!(choice.why.contains("HIGARA"));
}

#[test]
fn the_host_with_the_most_room_wins() {
    let candidates = [
        candidate(policy("SMALL", true, None), probe("amd64", 0..8, 16)),
        candidate(policy("BIG", true, None), probe("amd64", 0..28, 64)),
    ];
    let choice = choose(&lab_needs(), &candidates, "2026-12-22", false).unwrap();
    assert_eq!(choice.host, "BIG");
}

#[test]
fn nothing_fits_and_each_host_says_why() {
    let candidates = [
        candidate(
            policy("MARS", true, Some(("off limits", Some("2026-12-31")))),
            probe("amd64", 0..28, 64),
        ),
        candidate(policy("HIGARA", true, None), probe("amd64", 3..4, 16)),
        candidate(policy("MERCURY", true, None), probe("arm64", 0..12, 16)),
        candidate(policy("LAPTOP", false, None), probe("amd64", 0..12, 16)),
        candidate(policy("LOW", true, None), probe("amd64", 0..12, 2)),
        candidate(policy("DOWN", true, None), Err("ssh timed out".into())),
    ];
    let refusals = choose(&lab_needs(), &candidates, "2026-12-22", false).unwrap_err();
    let by = |host: &str| {
        refusals
            .iter()
            .find(|r| r.host == host)
            .unwrap()
            .reason
            .clone()
    };
    assert_eq!(by("MARS"), "excluded until 2026-12-31 (off limits)");
    assert_eq!(by("HIGARA"), "needs 6 free CPUs, has 1 after guards");
    assert_eq!(by("MERCURY"), "arch arm64, the lab needs amd64");
    assert_eq!(by("LAPTOP"), "privileged lab not agreed for this host");
    assert_eq!(by("LOW"), "needs 6.0 GiB free memory, has 2.0 GiB");
    assert_eq!(by("DOWN"), "probe failed: ssh timed out");
    assert_eq!(refusals.len(), 6);
}

#[test]
fn an_exclusion_without_an_end_date_holds_and_an_ended_one_does_not() {
    let forever = [candidate(
        policy("MARS", true, Some(("owner said no", None))),
        probe("amd64", 0..28, 64),
    )];
    let refusals = choose(&lab_needs(), &forever, "2026-12-22", false).unwrap_err();
    assert_eq!(refusals[0].reason, "excluded (owner said no)");

    let ended = [candidate(
        policy("MARS", true, Some(("owner said no", Some("2026-12-22")))),
        probe("amd64", 0..28, 64),
    )];
    assert!(choose(&lab_needs(), &ended, "2026-12-22", false).is_ok());
    assert!(choose(&lab_needs(), &ended, "2026-12-21", false).is_err());
}

#[test]
fn the_one_off_override_stands_in_for_the_inventory_yes_but_not_for_an_exclusion() {
    let candidates = [
        candidate(policy("LAPTOP", false, None), probe("amd64", 0..12, 16)),
        candidate(
            policy("MARS", false, Some(("off limits", None))),
            probe("amd64", 0..28, 64),
        ),
    ];
    let choice = choose(&lab_needs(), &candidates, "2026-12-22", true).unwrap();
    assert_eq!(choice.host, "LAPTOP");
}

#[test]
fn the_inventory_policy_reads_from_toml() {
    let host: HostPolicy = toml::from_str(
        "name = \"HIGARA\"\nclass = \"nas\"\nprivileged_lab = true\n[excluded]\nreason = \"busy\"\nuntil = \"2027-01-05\"\n",
    )
    .unwrap();
    assert!(host.privileged_lab);
    assert_eq!(host.excluded.unwrap().until.as_deref(), Some("2027-01-05"));
    let bare: HostPolicy = toml::from_str("name = \"X\"\nclass = \"pc\"\n").unwrap();
    assert!(!bare.privileged_lab);
    assert!(bare.excluded.is_none());
}
