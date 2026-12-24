use std::path::Path;

use crate::worker::{CpuInfo, Hardware, MemoryInfo, StorageDevice};

pub fn cpu(_cpuinfo: &str) -> CpuInfo {
    CpuInfo::default()
}

pub fn memory_bytes(_meminfo: &str) -> Option<u64> {
    None
}

pub fn smbios_memory(_table: &[u8]) -> MemoryInfo {
    MemoryInfo::default()
}

pub fn storage(_name: &str, _rotational: &str, _sectors: &str) -> Option<StorageDevice> {
    None
}

pub fn gpu_names(_nvidia_smi_list: &str) -> Vec<String> {
    Vec::new()
}

pub fn virtualized(_cpuinfo: &str, _sys_vendor: Option<&str>) -> bool {
    false
}

pub fn read(_proc_root: &Path, _sys_root: &Path) -> Hardware {
    Hardware::default()
}
