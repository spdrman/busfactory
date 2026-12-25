use busfactory_depot_core::lab_host::{
    env_lines, exclusion_active, host_probe, parse_busy, parse_cpuset, parse_docker_info, Busy,
    Choice, DockerInfo, Exclusion, Inventory,
};

const GIB: u64 = 1 << 30;

#[test]
fn the_inventory_holds_per_host_policy_and_defaults_the_guards() {
    let text = r#"
[hosts.higara]
class = "nas"
privileged_lab = true
docker = "ssh nas docker"

[hosts.mars]
class = "big"
excluded = { reason = "owner 2026-12-20", until = "2027-01-15" }
guard_cpus = 2
guard_memory_gib = 8
"#;
    let inventory = Inventory::from_toml(text).unwrap();
    let higara = &inventory.hosts["higara"];
    assert_eq!(higara.docker.as_deref(), Some("ssh nas docker"));
    assert_eq!((higara.guard_cpus, higara.guard_memory_gib), (1, 4));
    let mars = inventory.policy("mars").unwrap();
    assert_eq!(mars.name, "mars");
    assert!(!mars.privileged_lab);
    assert_eq!(mars.excluded.unwrap().until.as_deref(), Some("2027-01-15"));
    assert_eq!(inventory.hosts["mars"].guard_cpus, 2);
    assert!(inventory.policy("nobody").is_none());
    assert!(Inventory::from_toml("[hosts.x]\n").is_err());
}

#[test]
fn an_exclusion_holds_until_its_end_date() {
    let open = |until: Option<&str>| Exclusion {
        reason: "r".into(),
        until: until.map(String::from),
    };
    assert!(exclusion_active(&open(None), "2026-12-22"));
    assert!(exclusion_active(&open(Some("2026-12-23")), "2026-12-22"));
    assert!(!exclusion_active(&open(Some("2026-12-22")), "2026-12-22"));
    assert!(exclusion_active(&open(Some("soon")), "2026-12-22"));
}

#[test]
fn cpusets_parse_ranges_and_lists() {
    assert_eq!(parse_cpuset("22-23,26"), [22, 23, 26]);
    assert_eq!(parse_cpuset("0"), [0]);
    assert!(parse_cpuset("").is_empty());
    assert!(parse_cpuset("x-y").is_empty());
}

#[test]
fn docker_info_gives_arch_cpus_and_memory() {
    let info =
        parse_docker_info(r#"{"Architecture":"x86_64","NCPU":28,"MemTotal":67108864000}"#).unwrap();
    assert_eq!(
        info,
        DockerInfo {
            arch: "amd64".into(),
            cpus: 28,
            memory_bytes: 67_108_864_000
        }
    );
    let arm = parse_docker_info(r#"{"Architecture":"aarch64","NCPU":12,"MemTotal":1}"#).unwrap();
    assert_eq!(arm.arch, "arm64");
    assert!(parse_docker_info("{}").is_err());
}

#[test]
fn running_containers_say_what_they_pin_and_reserve() {
    let json = r#"[
      {"HostConfig": {"CpusetCpus": "22-23", "NanoCpus": 0, "Memory": 1073741824}},
      {"HostConfig": {"CpusetCpus": "", "NanoCpus": 2500000000, "Memory": 2147483648}},
      {"HostConfig": {"CpusetCpus": "", "NanoCpus": 0, "Memory": 0}}
    ]"#;
    let busy = parse_busy(json).unwrap();
    assert_eq!(
        busy.pinned_cpus.iter().copied().collect::<Vec<_>>(),
        [22, 23]
    );
    assert_eq!(busy.quota_cpus, 2.5);
    assert_eq!(busy.memory_bytes, 3 * GIB);
    assert_eq!(parse_busy("[]").unwrap(), Busy::default());
}

#[test]
fn free_cpus_leave_out_pins_quota_and_guards_from_the_bottom() {
    let info = DockerInfo {
        arch: "amd64".into(),
        cpus: 12,
        memory_bytes: 16 * GIB,
    };
    let busy = Busy {
        pinned_cpus: [10, 11].into_iter().collect(),
        quota_cpus: 2.5,
        memory_bytes: 3 * GIB,
    };
    let probe = host_probe(&info, &busy, 1, 4 * GIB);
    assert_eq!(probe.arch, "amd64");
    assert_eq!(probe.free_cpus, [4, 5, 6, 7, 8, 9]);
    assert_eq!(probe.free_memory_bytes, 9 * GIB);
}

#[test]
fn an_overbooked_host_has_nothing_free_and_no_underflow() {
    let info = DockerInfo {
        arch: "amd64".into(),
        cpus: 2,
        memory_bytes: GIB,
    };
    let busy = Busy {
        pinned_cpus: [0].into_iter().collect(),
        quota_cpus: 5.0,
        memory_bytes: 9 * GIB,
    };
    let probe = host_probe(&info, &busy, 1, 4 * GIB);
    assert!(probe.free_cpus.is_empty());
    assert_eq!(probe.free_memory_bytes, 0);
}

#[test]
fn the_env_lines_hand_the_choice_to_up_sh() {
    let choice = Choice {
        host: "HIGARA".into(),
        cpu_sets: vec!["6-7".into(), "8-11".into()],
        why: "HIGARA: 12 free CPUs".into(),
    };
    let lines = env_lines(&choice, Some("ssh nas docker"), true);
    assert_eq!(
        lines,
        "DEPOT_LAB_HOST='HIGARA'\nDEPOT_LAB_DOCKER='ssh nas docker'\nDEPOT_LAB_CPUSET_A='6-7'\nDEPOT_LAB_CPUSET_B='8-11'\nDEPOT_LAB_PRIVILEGED_OK=1\n"
    );
    let plain = env_lines(&choice, None, false);
    assert!(!plain.contains("DEPOT_LAB_DOCKER"));
    assert!(!plain.contains("PRIVILEGED_OK"));
    let quoted = env_lines(
        &Choice {
            host: "a'b".into(),
            ..choice
        },
        None,
        false,
    );
    assert!(quoted.contains("DEPOT_LAB_HOST='a'\\''b'"));
}
