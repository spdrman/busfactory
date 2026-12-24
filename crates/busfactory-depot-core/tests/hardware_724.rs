use busfactory_depot_core::hardware;
use busfactory_depot_core::worker::{Hardware, LoadReport, StorageKind, WorkerInfo};

const INTEL: &str = "processor\t: 0\nvendor_id\t: GenuineIntel\nmodel name\t: Intel(R) Core(TM) i7-14700F\nphysical id\t: 0\nsiblings\t: 4\ncpu cores\t: 2\nflags\t\t: fpu vme sse2\n\nprocessor\t: 1\nmodel name\t: Intel(R) Core(TM) i7-14700F\nphysical id\t: 0\nsiblings\t: 4\ncpu cores\t: 2\nflags\t\t: fpu vme sse2\n\nprocessor\t: 2\nmodel name\t: Intel(R) Core(TM) i7-14700F\nphysical id\t: 0\nsiblings\t: 4\ncpu cores\t: 2\nflags\t\t: fpu vme sse2\n\nprocessor\t: 3\nmodel name\t: Intel(R) Core(TM) i7-14700F\nphysical id\t: 0\nsiblings\t: 4\ncpu cores\t: 2\nflags\t\t: fpu vme sse2\n";

const APPLE_VM: &str = "processor\t: 0\nBogoMIPS\t: 48.00\nFeatures\t: fp asimd\nCPU implementer\t: 0x61\nCPU architecture: 8\nCPU part\t: 0x000\n\nprocessor\t: 1\nBogoMIPS\t: 48.00\nFeatures\t: fp asimd\nCPU implementer\t: 0x61\nCPU architecture: 8\nCPU part\t: 0x000\n";

fn smbios_type_17(size_mb: u16, kind: u8, speed: u16) -> Vec<u8> {
    let mut s = vec![0u8; 0x28];
    s[0] = 17;
    s[1] = 0x28;
    s[0x0C..0x0E].copy_from_slice(&size_mb.to_le_bytes());
    s[0x12] = kind;
    s[0x15..0x17].copy_from_slice(&speed.to_le_bytes());
    s[0x20..0x22].copy_from_slice(&speed.to_le_bytes());
    s.extend_from_slice(b"DIMM\0\0");
    s
}

fn smbios_table() -> Vec<u8> {
    let mut table = vec![0u8, 4, 0, 0, 0, 0];
    table.extend(smbios_type_17(0, 0x02, 0));
    table.extend(smbios_type_17(16384, 0x22, 5600));
    table.extend(smbios_type_17(0, 0x02, 0));
    table.extend(smbios_type_17(16384, 0x22, 5600));
    table.extend_from_slice(&[127, 4, 0, 0, 0, 0]);
    table
}

#[test]
fn issue_724_an_intel_cpuinfo_gives_the_model_the_cores_and_the_threads() {
    let cpu = hardware::cpu(INTEL);
    assert_eq!(cpu.model.as_deref(), Some("Intel(R) Core(TM) i7-14700F"));
    assert_eq!(cpu.cores, Some(2));
    assert_eq!(cpu.threads, Some(4));
}

#[test]
fn issue_724_an_arm_cpuinfo_without_a_model_name_names_the_implementer() {
    let cpu = hardware::cpu(APPLE_VM);
    assert_eq!(cpu.model.as_deref(), Some("Apple"));
    assert_eq!(cpu.cores, Some(2));
    assert_eq!(cpu.threads, Some(2));
}

#[test]
fn issue_724_meminfo_gives_the_memory_in_bytes() {
    let meminfo = "MemTotal:       32768000 kB\nMemFree:         1000 kB\n";
    assert_eq!(hardware::memory_bytes(meminfo), Some(32_768_000 * 1024));
    assert_eq!(hardware::memory_bytes("nothing here"), None);
}

#[test]
fn issue_724_the_smbios_table_gives_the_memory_type_speed_and_slots() {
    let memory = hardware::smbios_memory(&smbios_table());
    assert_eq!(memory.kind.as_deref(), Some("DDR5"));
    assert_eq!(memory.mt_s, Some(5600));
    assert_eq!(memory.slots, Some(4));
    assert_eq!(memory.slots_used, Some(2));
    assert_eq!(hardware::smbios_memory(&[1, 2, 3]).kind, None);
}

#[test]
fn issue_724_block_devices_become_nvme_ssd_or_hdd_and_virtual_ones_are_left_out() {
    let nvme = hardware::storage("nvme0n1", "0\n", "1953525168\n").unwrap();
    assert_eq!(nvme.kind, Some(StorageKind::Nvme));
    assert_eq!(nvme.bytes, Some(1_953_525_168 * 512));
    assert_eq!(
        hardware::storage("sda", "1\n", "100\n").unwrap().kind,
        Some(StorageKind::Hdd)
    );
    assert_eq!(
        hardware::storage("sdb", "0\n", "100\n").unwrap().kind,
        Some(StorageKind::Ssd)
    );
    for gone in ["loop0", "ram0", "zram0", "dm-0", "sr0", "md127", "nbd0"] {
        assert_eq!(hardware::storage(gone, "0", "100"), None, "{gone}");
    }
}

#[test]
fn issue_724_the_card_list_gives_the_gpu_names() {
    let text = "GPU 0: NVIDIA GeForce RTX 4060 (UUID: GPU-4f2a)\nGPU 1: NVIDIA A2 (UUID: GPU-77)\n";
    assert_eq!(
        hardware::gpu_names(text),
        vec!["NVIDIA GeForce RTX 4060", "NVIDIA A2"]
    );
}

#[test]
fn issue_724_a_hypervisor_flag_or_a_vm_vendor_means_virtual() {
    assert!(!hardware::virtualized(
        INTEL,
        Some("Micro-Star International Co., Ltd.")
    ));
    assert!(hardware::virtualized("flags\t: fpu hypervisor\n", None));
    assert!(hardware::virtualized(INTEL, Some("QEMU\n")));
}

#[test]
fn issue_724_read_takes_what_proc_and_sys_have_and_leaves_the_rest_unknown() {
    let root = tempfile::tempdir().unwrap();
    let proc = root.path().join("proc");
    let sys = root.path().join("sys");
    std::fs::create_dir_all(proc.join("sys/kernel")).unwrap();
    std::fs::write(proc.join("cpuinfo"), INTEL).unwrap();
    std::fs::write(proc.join("meminfo"), "MemTotal:       1024 kB\n").unwrap();
    std::fs::write(proc.join("sys/kernel/osrelease"), "6.8.0-49-generic\n").unwrap();
    for (name, rotational) in [("nvme0n1", "0"), ("loop0", "0")] {
        let dir = sys.join("block").join(name).join("queue");
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("rotational"), rotational).unwrap();
        std::fs::write(sys.join("block").join(name).join("size"), "2048\n").unwrap();
    }
    let hw = hardware::read(&proc, &sys);
    assert_eq!(hw.cpu.as_ref().and_then(|c| c.threads), Some(4));
    assert_eq!(hw.memory.as_ref().and_then(|m| m.bytes), Some(1024 * 1024));
    assert_eq!(hw.memory.as_ref().and_then(|m| m.kind.as_deref()), None);
    assert_eq!(hw.kernel.as_deref(), Some("6.8.0-49-generic"));
    assert_eq!(hw.storage.len(), 1, "{:?}", hw.storage);
    assert_eq!(hw.storage[0].name, "nvme0n1");
    assert!(hw.arch.is_some());
    let empty = tempfile::tempdir().unwrap();
    let nothing = hardware::read(empty.path(), empty.path());
    assert_eq!(nothing.cpu, None);
    assert!(nothing.storage.is_empty());
}

#[test]
fn issue_724_a_load_report_carries_the_hardware_and_an_old_one_still_parses() {
    let old: LoadReport =
        serde_json::from_str(r#"{"cpu_pct":1,"io_pct":2,"memory_pct":3,"load1_x100":4}"#).unwrap();
    assert_eq!(old.hardware, None);
    let report = LoadReport {
        hardware: Some(Hardware {
            kernel: Some("6.8.0".into()),
            ..Hardware::default()
        }),
        ..old
    };
    let again: LoadReport = serde_json::from_str(&serde_json::to_string(&report).unwrap()).unwrap();
    assert_eq!(again, report);
}

#[test]
fn issue_724_worker_json_from_an_old_coordinator_has_no_hardware_engine_or_declared_node() {
    let old: WorkerInfo = serde_json::from_value(serde_json::json!({
        "id": "n1",
        "hostname": "n1",
        "platform": {"arch": "amd64"},
        "eligible": true,
        "availability": "ready",
        "total": {"nano_cpus": 1_000_000_000u64, "memory_bytes": 1u64 << 30},
        "reserved": null,
        "observed_at_ms": 0,
    }))
    .unwrap();
    assert_eq!((old.hardware, old.engine, old.declared), (None, None, None));
}
