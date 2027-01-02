//! CPU and memory. CPU is NanoCPUs and memory is bytes, both integers; the text forms are parsed
//! with decimal arithmetic so `2.5` and `1.5GiB` convert exactly or not at all.
//!
//! One pair of numbers covers seat reservation and limit: the Swarm service reserves exactly what it
//! is limited to, so nothing is overcommitted.

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use crate::error::{DepotError, ErrorCode};

pub const NANOS_PER_CPU: u64 = 1_000_000_000;
/// One thousandth of a CPU.
pub const MIN_NANO_CPUS: u64 = 1_000_000;
/// Docker refuses a memory limit below 6 MiB.
pub const MIN_MEMORY_BYTES: u64 = 6 * 1024 * 1024;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct ResourceRequest {
    pub nano_cpus: u64,
    pub memory_bytes: u64,
}

impl ResourceRequest {
    /// From the text forms, e.g. `("2.5", "4GiB")`.
    pub fn parse(cpu: &str, memory: &str) -> Result<Self, DepotError> {
        let r = Self {
            nano_cpus: parse_cpu(cpu)?,
            memory_bytes: parse_bytes(memory)?,
        };
        r.check()?;
        Ok(r)
    }

    /// Positive and large enough for Docker to accept.
    pub fn check(&self) -> Result<(), DepotError> {
        if self.nano_cpus < MIN_NANO_CPUS {
            return Err(bad(format!(
                "cpu must be at least 0.001, got {} NanoCPUs",
                self.nano_cpus
            )));
        }
        if self.memory_bytes < MIN_MEMORY_BYTES {
            return Err(bad(format!(
                "memory must be at least 6MiB, got {} bytes",
                self.memory_bytes
            )));
        }
        Ok(())
    }

    /// The operator's per-passenger ceiling.
    pub fn check_cap(&self, cap: &Self) -> Result<(), DepotError> {
        if self.nano_cpus > cap.nano_cpus {
            return Err(DepotError::new(
                ErrorCode::ResourceCapExceeded,
                format!(
                    "cpu {} is over this fleet's limit of {}",
                    format_cpu(self.nano_cpus),
                    format_cpu(cap.nano_cpus)
                ),
            ));
        }
        if self.memory_bytes > cap.memory_bytes {
            return Err(DepotError::new(
                ErrorCode::ResourceCapExceeded,
                format!(
                    "memory {} is over this fleet's limit of {}",
                    format_memory(self.memory_bytes),
                    format_memory(cap.memory_bytes)
                ),
            ));
        }
        Ok(())
    }

    /// Whether `self` fits inside `room` in both dimensions.
    pub fn fits(&self, room: &Self) -> bool {
        self.nano_cpus <= room.nano_cpus && self.memory_bytes <= room.memory_bytes
    }
}

fn bad(message: String) -> DepotError {
    DepotError::new(ErrorCode::InvalidResourceRequest, message)
}

/// `digits[.digits]` times `unit`, exact or an error. No signs, exponents, `inf` or `nan`.
fn scaled(number: &str, unit: u64) -> Option<u64> {
    let (int, frac) = number.split_once('.').unwrap_or((number, ""));
    let digits = |s: &str| s.bytes().all(|b| b.is_ascii_digit());
    if int.is_empty() || !digits(int) || !digits(frac) || (number.contains('.') && frac.is_empty())
    {
        return None;
    }
    let mut total = u128::from(int.parse::<u64>().ok()?) * u128::from(unit);
    let frac = frac.trim_end_matches('0');
    if !frac.is_empty() {
        let scale = 10u128.checked_pow(u32::try_from(frac.len()).ok()?)?;
        let part = frac.parse::<u128>().ok()?.checked_mul(u128::from(unit))?;
        if part % scale != 0 {
            return None;
        }
        total += part / scale;
    }
    u64::try_from(total).ok()
}

/// `4`, `2.5`, `0.001` into NanoCPUs.
pub fn parse_cpu(text: &str) -> Result<u64, DepotError> {
    scaled(text.trim(), NANOS_PER_CPU)
        .filter(|n| *n > 0)
        .ok_or_else(|| {
            bad(format!(
                "cpu {text:?} is not a positive number such as 2 or 2.5 (at most 9 decimals)"
            ))
        })
}

/// `512MiB`, `4GiB`, `1.5GiB`, `1048576` into bytes. Binary units only, so nothing is ambiguous.
pub fn parse_bytes(text: &str) -> Result<u64, DepotError> {
    let t = text.trim();
    let split = t.find(|c: char| c.is_ascii_alphabetic()).unwrap_or(t.len());
    let (number, unit) = t.split_at(split);
    let unit = match unit {
        "" | "B" => Some(1),
        "KiB" => Some(1 << 10),
        "MiB" => Some(1 << 20),
        "GiB" => Some(1 << 30),
        "TiB" => Some(1 << 40),
        _ => None,
    };
    unit.and_then(|u| scaled(number.trim(), u))
        .filter(|n| *n > 0)
        .ok_or_else(|| bad(format!("size {text:?} is not a positive size such as 512MiB or 4GiB (units: B, KiB, MiB, GiB, TiB)")))
}

/// `2.5` for 2500000000.
pub fn format_cpu(nano_cpus: u64) -> String {
    let (int, frac) = (nano_cpus / NANOS_PER_CPU, nano_cpus % NANOS_PER_CPU);
    if frac == 0 {
        int.to_string()
    } else {
        format!("{int}.{}", format!("{frac:09}").trim_end_matches('0'))
    }
}

pub fn format_memory(bytes: u64) -> String {
    let gib = 1u64 << 30;
    format!("{}GiB", bytes / gib + u64::from(bytes % gib >= gib / 2))
}

pub fn format_size(bytes: u64) -> String {
    let units = [
        ("TiB", 1u64 << 40),
        ("GiB", 1 << 30),
        ("MiB", 1 << 20),
        ("KiB", 1 << 10),
    ];
    for (at, (unit, size)) in units.into_iter().enumerate() {
        if bytes >= size {
            let size = u128::from(size);
            let whole = (u128::from(bytes) + size / 2) / size;
            if whole >= 1024 && at > 0 {
                return format!("1{}", units[at - 1].0);
            }
            let tenths = (u128::from(bytes) * 10 + size / 2) / size;
            return if tenths < 100 && tenths % 10 != 0 {
                format!("{}.{}{unit}", tenths / 10, tenths % 10)
            } else {
                format!("{whole}{unit}")
            };
        }
    }
    format!("{bytes}B")
}

pub fn format_bytes(bytes: u64) -> String {
    for (unit, size) in [
        ("TiB", 1u64 << 40),
        ("GiB", 1 << 30),
        ("MiB", 1 << 20),
        ("KiB", 1 << 10),
    ] {
        if bytes >= size && bytes % size == 0 {
            return format!("{}{unit}", bytes / size);
        }
    }
    format!("{bytes}B")
}
