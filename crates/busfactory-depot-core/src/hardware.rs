use std::collections::BTreeSet;
use std::path::Path;

use crate::worker::{CpuInfo, Hardware, MemoryInfo, StorageDevice, StorageKind};

const MAX_TEXT: usize = 120;
const MAX_DEVICES: usize = 32;

fn field<'a>(line: &'a str, name: &str) -> Option<&'a str> {
    let (key, value) = line.split_once(':')?;
    (key.trim() == name).then(|| value.trim())
}

fn short(text: &str) -> String {
    text.trim()
        .chars()
        .filter(|c| !c.is_control())
        .take(MAX_TEXT)
        .collect()
}

pub fn cpu(cpuinfo: &str) -> CpuInfo {
    let first = |name: &str| cpuinfo.lines().find_map(|l| field(l, name));
    let threads = cpuinfo
        .lines()
        .filter(|l| field(l, "processor").is_some())
        .count();
    let threads = u32::try_from(threads).ok().filter(|t| *t > 0);
    let sockets = cpuinfo
        .lines()
        .filter_map(|l| field(l, "physical id"))
        .collect::<BTreeSet<_>>()
        .len()
        .max(1);
    let per_socket = first("cpu cores").and_then(|c| c.parse::<u32>().ok());
    let cores = per_socket
        .map(|c| c.saturating_mul(u32::try_from(sockets).unwrap_or(1)))
        .or(threads);
    let vendor = first("CPU implementer").map(|code| match code {
        "0x41" => "Arm".to_owned(),
        "0x42" => "Broadcom".to_owned(),
        "0x48" => "HiSilicon".to_owned(),
        "0x51" => "Qualcomm".to_owned(),
        "0x61" => "Apple".to_owned(),
        "0xc0" => "Ampere".to_owned(),
        other => format!("CPU implementer {}", short(other)),
    });
    CpuInfo {
        model: first("model name")
            .or_else(|| first("Model"))
            .map(short)
            .or(vendor),
        cores,
        threads,
    }
}

pub fn memory_bytes(meminfo: &str) -> Option<u64> {
    meminfo_bytes(meminfo, "MemTotal")
}

pub fn memory_available_bytes(meminfo: &str) -> Option<u64> {
    meminfo_bytes(meminfo, "MemAvailable")
}

fn meminfo_bytes(meminfo: &str, name: &str) -> Option<u64> {
    let kib: u64 = meminfo
        .lines()
        .find_map(|l| field(l, name))?
        .split_whitespace()
        .next()?
        .parse()
        .ok()?;
    kib.checked_mul(1024)
}

pub fn smbios_memory(table: &[u8]) -> MemoryInfo {
    let word = |s: &[u8], at: usize| s.get(at..at + 2).map(|b| u16::from_le_bytes([b[0], b[1]]));
    let (mut slots, mut used, mut kind, mut speed) = (0u32, 0u32, None, None);
    let mut at = 0;
    while let (Some(&kind_of), Some(&length)) = (table.get(at), table.get(at + 1)) {
        let length = usize::from(length);
        if length < 4 || at + length > table.len() {
            break;
        }
        let structure = &table[at..at + length];
        if kind_of == 17 {
            slots += 1;
            let size = word(structure, 0x0C).unwrap_or(0);
            if size != 0 && size != 0xFFFF {
                used += 1;
                if kind.is_none() {
                    kind = structure.get(0x12).and_then(|code| match code {
                        0x12 => Some("DDR"),
                        0x13 => Some("DDR2"),
                        0x18 => Some("DDR3"),
                        0x1A => Some("DDR4"),
                        0x1B => Some("LPDDR"),
                        0x1C => Some("LPDDR2"),
                        0x1D => Some("LPDDR3"),
                        0x1E => Some("LPDDR4"),
                        0x22 => Some("DDR5"),
                        0x23 => Some("LPDDR5"),
                        _ => None,
                    });
                    let configured = word(structure, 0x20).filter(|s| *s != 0 && *s != 0xFFFF);
                    let rated = word(structure, 0x15).filter(|s| *s != 0 && *s != 0xFFFF);
                    speed = configured.or(rated).map(u32::from);
                }
            }
        }
        if kind_of == 127 {
            break;
        }
        let mut end = at + length;
        while end + 1 < table.len() && !(table[end] == 0 && table[end + 1] == 0) {
            end += 1;
        }
        at = end + 2;
    }
    MemoryInfo {
        bytes: None,
        kind: kind.map(str::to_owned),
        mt_s: speed,
        slots: (slots > 0).then_some(slots),
        slots_used: (slots > 0).then_some(used),
    }
}

pub fn storage(name: &str, rotational: &str, sectors: &str) -> Option<StorageDevice> {
    let skipped = ["loop", "ram", "zram", "dm-", "sr", "md", "nbd", "fd"];
    if skipped.iter().any(|p| name.starts_with(p)) {
        return None;
    }
    let kind = if name.starts_with("nvme") {
        Some(StorageKind::Nvme)
    } else {
        match rotational.trim() {
            "0" => Some(StorageKind::Ssd),
            "1" => Some(StorageKind::Hdd),
            _ => None,
        }
    };
    Some(StorageDevice {
        name: short(name),
        kind,
        bytes: sectors
            .trim()
            .parse::<u64>()
            .ok()
            .and_then(|s| s.checked_mul(512)),
    })
}

pub fn gpu_names(nvidia_smi_list: &str) -> Vec<String> {
    nvidia_smi_list
        .lines()
        .filter(|l| l.starts_with("GPU "))
        .filter_map(|l| {
            let (_, rest) = l.split_once(": ")?;
            Some(short(rest.split(" (UUID:").next()?))
        })
        .take(MAX_DEVICES)
        .collect()
}

pub fn virtualized(cpuinfo: &str, sys_vendor: Option<&str>) -> bool {
    let flagged = cpuinfo
        .lines()
        .filter_map(|l| field(l, "flags"))
        .any(|flags| flags.split_whitespace().any(|f| f == "hypervisor"));
    let apple_guest = cpuinfo
        .lines()
        .filter_map(|l| field(l, "CPU implementer"))
        .any(|code| code == "0x61");
    let vendors = [
        "QEMU",
        "KVM",
        "VMware",
        "innotek",
        "VirtualBox",
        "Xen",
        "Parallels",
        "BHYVE",
        "Virtual",
    ];
    flagged
        || apple_guest
        || sys_vendor.is_some_and(|v| vendors.iter().any(|known| v.contains(known)))
}

pub fn read(proc_root: &Path, sys_root: &Path) -> Hardware {
    let text = |path: &Path| std::fs::read_to_string(path).ok();
    let cpuinfo = text(&proc_root.join("cpuinfo"));
    let mut memory = std::fs::read(sys_root.join("firmware/dmi/tables/DMI"))
        .map(|table| smbios_memory(&table))
        .unwrap_or_default();
    memory.bytes = text(&proc_root.join("meminfo"))
        .as_deref()
        .and_then(memory_bytes);
    let mut storage: Vec<StorageDevice> = std::fs::read_dir(sys_root.join("block"))
        .into_iter()
        .flatten()
        .flatten()
        .filter_map(|entry| {
            let name = entry.file_name().to_string_lossy().into_owned();
            let path = entry.path();
            storage(
                &name,
                &text(&path.join("queue/rotational")).unwrap_or_default(),
                &text(&path.join("size")).unwrap_or_default(),
            )
        })
        .collect();
    storage.sort_by(|a, b| a.name.cmp(&b.name));
    storage.truncate(MAX_DEVICES);
    let arch = match std::env::consts::ARCH {
        "x86_64" => "amd64",
        "aarch64" => "arm64",
        other => other,
    };
    Hardware {
        cpu: cpuinfo.as_deref().map(cpu),
        memory: (memory != MemoryInfo::default()).then_some(memory),
        gpus: Vec::new(),
        storage,
        kernel: text(&proc_root.join("sys/kernel/osrelease"))
            .map(|k| short(&k))
            .filter(|k| !k.is_empty()),
        arch: Some(arch.to_owned()),
        virtualized: virtualized(
            cpuinfo.as_deref().unwrap_or_default(),
            Some(
                ["sys_vendor", "product_name"]
                    .iter()
                    .filter_map(|name| text(&sys_root.join("class/dmi/id").join(name)))
                    .collect::<Vec<_>>()
                    .join(" "),
            )
            .filter(|v| !v.trim().is_empty())
            .as_deref(),
        ),
    }
}

impl Hardware {
    pub fn bounded(mut self) -> Self {
        let cut = |s: &mut Option<String>| {
            if let Some(text) = s.as_mut() {
                *text = short(text);
            }
        };
        if let Some(cpu) = self.cpu.as_mut() {
            cut(&mut cpu.model);
        }
        if let Some(memory) = self.memory.as_mut() {
            cut(&mut memory.kind);
        }
        self.gpus.truncate(MAX_DEVICES);
        for gpu in &mut self.gpus {
            cut(&mut gpu.model);
        }
        self.storage.truncate(MAX_DEVICES);
        for device in &mut self.storage {
            device.name = short(&device.name);
        }
        cut(&mut self.kernel);
        cut(&mut self.arch);
        self
    }
}
