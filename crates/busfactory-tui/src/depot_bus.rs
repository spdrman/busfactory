use std::cell::{Cell, RefCell};

use busfactory_core::KeyCode;
use busfactory_depot_core::api::FleetLimits;
use busfactory_depot_core::bus::{EngineInfo, GpuCard, Hardware, StorageDevice, StorageKind};
use busfactory_depot_core::drive_life::{DriveKind, DriveLife};
use busfactory_depot_core::resources::format_cpu;
use busfactory_depot_core::{Availability, BusInfo, PassengerStatus};
use busfactory_trace::view::clean;
use ratatui::buffer::Buffer;
use ratatui::layout::Rect;
use ratatui::style::{Modifier, Style};
use ratatui::widgets::{Clear, Widget};

use crate::depot::{ago, short_id, Cut, Lines};
use crate::screens::centred;
use crate::theme::{Interact, Theme};
use crate::widgets::{clip, panel, put};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Part {
    Root,
    Cpu,
    Memory,
    Gpus,
    Gpu(usize),
    Storage,
    Disk(usize),
    Network,
    Runtime,
}

struct Row {
    part: Part,
    prefix: String,
    label: String,
    summary: String,
    branch: bool,
}

#[derive(Debug)]
pub struct BusView {
    pub(crate) id: String,
    at: Part,
    folded: Vec<Part>,
    rows: RefCell<Vec<(Rect, Part)>>,
    area: Cell<Rect>,
}

pub(crate) struct Seen<'a> {
    pub(crate) bus: Option<&'a BusInfo>,
    pub(crate) running: Vec<&'a PassengerStatus>,
    pub(crate) now_ms: u64,
    pub(crate) limits: Option<FleetLimits>,
    pub(crate) drives: &'a [DriveLife],
}

impl BusView {
    pub(crate) fn new(id: String) -> Self {
        Self {
            id,
            at: Part::Root,
            folded: Vec::new(),
            rows: RefCell::new(Vec::new()),
            area: Cell::new(Rect::default()),
        }
    }

    pub(crate) fn click(&mut self, x: u16, y: u16) -> bool {
        let inside = |r: Rect| x >= r.x && x < r.right() && y >= r.y && y < r.bottom();
        if !inside(self.area.get()) {
            return false;
        }
        let hit = self
            .rows
            .borrow()
            .iter()
            .find(|(r, _)| inside(*r))
            .map(|(_, p)| *p);
        if let Some(part) = hit {
            if part == self.at {
                self.toggle(part);
            } else {
                self.at = part;
            }
        }
        true
    }

    pub(crate) fn key(&mut self, code: KeyCode, w: Option<&BusInfo>) -> bool {
        let rows = w.map_or_else(Vec::new, |w| tree(w, &self.folded));
        let at = rows.iter().position(|r| r.part == self.at).unwrap_or(0);
        let branch = rows.get(at).is_some_and(|r| r.branch);
        match code {
            KeyCode::Esc | KeyCode::Char('q') => return false,
            KeyCode::Up | KeyCode::Char('k') => {
                self.at = rows
                    .get(at.saturating_sub(1))
                    .map_or(Part::Root, |r| r.part);
            }
            KeyCode::Down | KeyCode::Char('j') => {
                if let Some(r) = rows.get(at + 1) {
                    self.at = r.part;
                }
            }
            KeyCode::Enter if branch => self.toggle(self.at),
            KeyCode::Right if branch => self.folded.retain(|p| *p != self.at),
            KeyCode::Left if branch && !self.folded.contains(&self.at) => self.folded.push(self.at),
            KeyCode::Left => self.at = parent(self.at),
            _ => {}
        }
        true
    }

    fn toggle(&mut self, part: Part) {
        if self.folded.contains(&part) {
            self.folded.retain(|p| *p != part);
        } else {
            self.folded.push(part);
        }
    }
}

fn parent(part: Part) -> Part {
    match part {
        Part::Gpu(_) => Part::Gpus,
        Part::Disk(_) => Part::Storage,
        _ => Part::Root,
    }
}

fn human(bytes: u64) -> String {
    let units = [
        ("TiB", 1u64 << 40),
        ("GiB", 1 << 30),
        ("MiB", 1 << 20),
        ("KiB", 1 << 10),
    ];
    for (unit, size) in units {
        if bytes >= size {
            let tenths = (u128::from(bytes) * 10 + u128::from(size) / 2) / u128::from(size);
            return if tenths % 10 == 0 {
                format!("{} {unit}", tenths / 10)
            } else {
                format!("{}.{} {unit}", tenths / 10, tenths % 10)
            };
        }
    }
    format!("{bytes} B")
}

fn known<T: ToString>(value: Option<T>) -> String {
    value.map_or_else(|| "unknown".to_owned(), |v| clean(&v.to_string(), 80))
}

fn cpu_summary(w: &BusInfo, hw: Option<&Hardware>) -> String {
    let cpu = hw.and_then(|h| h.cpu.as_ref());
    let model = known(cpu.and_then(|c| c.model.as_deref()));
    let count = match (cpu.and_then(|c| c.cores), cpu.and_then(|c| c.threads)) {
        (Some(c), Some(t)) if c != t => format!("{c} cores / {t} threads"),
        (Some(c), _) => format!("{c} cores"),
        (None, Some(t)) => format!("{t} threads"),
        (None, None) => format!("{} cpus advertised", format_cpu(w.total.nano_cpus)),
    };
    format!("{model}, {count}, {}", w.platform.arch.as_str())
}

fn on_host(w: &BusInfo) -> String {
    format!("virtual, on {}", clean(w.display_name(), 40))
}

fn memory_kind(w: &BusInfo, hw: Option<&Hardware>) -> String {
    if hw.is_some_and(|h| h.virtualized) {
        return on_host(w);
    }
    let memory = hw.and_then(|h| h.memory.as_ref());
    match (
        memory.and_then(|m| m.kind.as_deref()),
        memory.and_then(|m| m.mt_s),
    ) {
        (Some(kind), Some(speed)) => format!("{}-{speed}", clean(kind, 20)),
        (Some(kind), None) => clean(kind, 20),
        (None, _) => "type unknown".to_owned(),
    }
}

fn memory_slots(hw: Option<&Hardware>) -> Option<String> {
    let memory = hw.and_then(|h| h.memory.as_ref())?;
    Some(format!(
        "{} of {} slots used",
        memory.slots_used?, memory.slots?
    ))
}

fn memory_summary(w: &BusInfo, hw: Option<&Hardware>) -> String {
    let base = format!("{} {}", human(memory_bytes(w, hw)), memory_kind(w, hw));
    match memory_slots(hw) {
        Some(slots) if !hw.is_some_and(|h| h.virtualized) => format!("{base}, {slots}"),
        _ => base,
    }
}

fn memory_bytes(w: &BusInfo, hw: Option<&Hardware>) -> u64 {
    hw.and_then(|h| h.memory.as_ref())
        .and_then(|m| m.bytes)
        .unwrap_or(w.total.memory_bytes)
}

fn card_summary(card: &GpuCard) -> String {
    format!(
        "{}, {}",
        known(card.model.as_deref()),
        card.vram_bytes.map_or_else(
            || "VRAM unknown".to_owned(),
            |b| format!("{} VRAM", human(b))
        )
    )
}

fn storage_kind(device: &StorageDevice, w: &BusInfo, hw: &Hardware) -> String {
    if hw.virtualized {
        return on_host(w);
    }
    match device.kind {
        Some(StorageKind::Nvme) => "NVMe".to_owned(),
        Some(StorageKind::Ssd) => "SSD".to_owned(),
        Some(StorageKind::Hdd) => "HDD".to_owned(),
        None => "type unknown".to_owned(),
    }
}

fn disk_summary(device: &StorageDevice, w: &BusInfo, hw: &Hardware) -> String {
    format!(
        "{}, {}",
        storage_kind(device, w, hw),
        device
            .bytes
            .map_or_else(|| "size unknown".to_owned(), human)
    )
}

fn capital(word: &str) -> String {
    let mut chars = word.chars();
    chars
        .next()
        .map_or_else(String::new, |c| c.to_uppercase().chain(chars).collect())
}

fn runtime_summary(w: &BusInfo) -> String {
    let engine = w.engine.as_ref();
    let kernel = w.hardware.as_ref().and_then(|h| h.kernel.as_deref());
    if engine.is_none() && kernel.is_none() {
        return "unknown".to_owned();
    }
    let os = engine
        .and_then(|e| e.os.as_deref())
        .map_or_else(|| "OS unknown".to_owned(), |os| capital(&clean(os, 20)));
    format!(
        "Docker {}, {os} {}, swarm {}",
        known(engine.and_then(|e| e.version.as_deref())),
        kernel.map_or_else(|| "kernel unknown".to_owned(), |k| clean(k, 60)),
        engine
            .and_then(|e| e.role.as_deref())
            .map_or_else(|| "role unknown".to_owned(), |r| clean(r, 20))
    )
}

fn tree(w: &BusInfo, folded: &[Part]) -> Vec<Row> {
    let hw = w.hardware.as_ref();
    let cards = hw.map_or(&[][..], |h| h.gpus.as_slice());
    let devices = hw.map_or(&[][..], |h| h.storage.as_slice());
    let gpu_summary = match cards {
        [] if w.gpus.total > 0 => format!("{} advertised, model unknown", w.gpus.total),
        [] => "unknown".to_owned(),
        [one] => card_summary(one),
        many => format!("{} cards", many.len()),
    };
    let storage_summary = match devices.len() {
        0 => "unknown".to_owned(),
        1 => String::new(),
        n => format!("{n} devices"),
    };
    let top = [
        (Part::Cpu, "CPU", cpu_summary(w, hw), false),
        (Part::Memory, "Memory", memory_summary(w, hw), false),
        (Part::Gpus, "GPU", gpu_summary, cards.len() > 1),
        (
            Part::Storage,
            "Storage",
            storage_summary,
            !devices.is_empty(),
        ),
        (
            Part::Network,
            "Network",
            known(w.engine.as_ref().and_then(|e| e.addr.as_deref())),
            false,
        ),
        (Part::Runtime, "Runtime", runtime_summary(w), false),
    ];
    let mut rows = vec![Row {
        part: Part::Root,
        prefix: String::new(),
        label: clean(w.display_name(), 40),
        summary: String::new(),
        branch: false,
    }];
    let last_top = top.len() - 1;
    for (i, (part, label, summary, branch)) in top.into_iter().enumerate() {
        let last = i == last_top;
        rows.push(Row {
            part,
            prefix: if last { "└─ " } else { "├─ " }.to_owned(),
            label: label.to_owned(),
            summary,
            branch,
        });
        if !branch || folded.contains(&part) {
            continue;
        }
        let stem = if last { "   " } else { "│  " };
        let children: Vec<(Part, String, String)> = match part {
            Part::Gpus => cards
                .iter()
                .enumerate()
                .map(|(n, c)| (Part::Gpu(n), format!("gpu{n}"), card_summary(c)))
                .collect(),
            Part::Storage => hw.map_or_else(Vec::new, |hw| {
                devices
                    .iter()
                    .enumerate()
                    .map(|(n, d)| (Part::Disk(n), clean(&d.name, 20), disk_summary(d, w, hw)))
                    .collect()
            }),
            _ => Vec::new(),
        };
        let last_child = children.len().saturating_sub(1);
        for (n, (part, label, summary)) in children.into_iter().enumerate() {
            rows.push(Row {
                part,
                prefix: format!(
                    "{stem}{}",
                    if n == last_child {
                        "└─ "
                    } else {
                        "├─ "
                    }
                ),
                label,
                summary,
                branch: false,
            });
        }
    }
    rows
}

fn not_set<T: ToString>(value: Option<T>) -> String {
    value.map_or_else(|| "not set".to_owned(), |v| clean(&v.to_string(), 200))
}

fn listed(values: &[String]) -> String {
    if values.is_empty() {
        "not set".to_owned()
    } else {
        clean(&values.join(", "), 200)
    }
}

fn root_detail(w: &BusInfo, seen: &Seen<'_>) -> Vec<(String, Vec<(String, String)>)> {
    let pair = |k: &str, v: String| (k.to_owned(), v);
    let availability = match w.availability {
        Availability::Ready => "ready",
        Availability::Draining => "draining",
        Availability::Down => "down",
        Availability::Unknown => "unknown",
    };
    let identity = vec![
        pair("hostname", clean(&w.hostname, 80)),
        pair("bus id", clean(&w.id, 80)),
        pair("depot.host", not_set(w.host.as_deref())),
        pair(
            "role",
            if w.hosts_coordinator {
                "runs the coordinator".to_owned()
            } else {
                "bus".to_owned()
            },
        ),
        pair(
            "availability",
            match w.availability_reason.as_deref() {
                Some(why) => format!("{availability} ({})", clean(why, 120)),
                None => availability.to_owned(),
            },
        ),
    ];
    let mut eligibility = vec![pair(
        "eligible",
        if w.eligible { "yes" } else { "no" }.to_owned(),
    )];
    eligibility.extend(
        w.ineligible_reasons
            .iter()
            .map(|r| pair("because", clean(r, 200))),
    );
    let gpus = if w.gpus.is_none() {
        "not set".to_owned()
    } else {
        let mut words = format!("{} of {} reserved", w.gpus.reserved, w.gpus.total);
        for problem in [&w.gpus.problem, &w.gpus.unhealthy].into_iter().flatten() {
            words.push_str(&format!(", {}", clean(problem, 120)));
        }
        words
    };
    let disk = w.disk.map(|d| {
        format!(
            "budget {}, {} reserved, {} free of {}",
            d.budget.map_or_else(|| "not set".to_owned(), human),
            human(d.reserved),
            d.free.map_or_else(|| "unknown".to_owned(), human),
            d.total.map_or_else(|| "unknown".to_owned(), human)
        )
    });
    let guard = w.guard.map(|g| {
        format!(
            "{} cpu, {} held for the guard",
            format_cpu(g.nano_cpus),
            human(g.memory_bytes)
        )
    });
    let declared = w.declared.as_ref();
    let from_config = |value: Option<Option<String>>| match value {
        None => "unknown".to_owned(),
        Some(v) => not_set(v),
    };
    let config = vec![
        pair("labels", listed(&w.labels)),
        pair("exclusive", listed(&w.exclusive)),
        pair("gpus", gpus),
        pair("disk", not_set(disk)),
        pair("disk budget", from_config(declared.map(|d| d.disk.clone()))),
        pair(
            "disk slots",
            from_config(declared.map(|d| d.disk_slots.map(|n| n.to_string()))),
        ),
        pair(
            "disk group",
            from_config(declared.map(|d| d.disk_group.clone())),
        ),
        pair(
            "work volume",
            from_config(declared.map(|d| d.work_volume.clone())),
        ),
        pair(
            "engine tunnel",
            declared.map_or_else(
                || "unknown".to_owned(),
                |d| if d.engine_tunnel { "yes" } else { "no" }.to_owned(),
            ),
        ),
        pair("guard", not_set(guard)),
    ];
    let percent = |pick: fn(&FleetLimits) -> u32| {
        seen.limits.map_or_else(
            || "unknown".to_owned(),
            |l| format!("above {}% holds passengers back", pick(&l)),
        )
    };
    let limits = vec![
        pair("cpu pressure", percent(|l| l.max_cpu_pressure)),
        pair("io pressure", percent(|l| l.max_io_pressure)),
        pair("mem pressure", percent(|l| l.max_memory_pressure)),
        pair(
            "unreported",
            seen.limits.map_or_else(
                || "unknown".to_owned(),
                |l| {
                    l.unreported_max_passengers.map_or_else(
                        || "no cap without a load report".to_owned(),
                        |n| format!("{n} passengers at most without a load report"),
                    )
                },
            ),
        ),
    ];
    let (cpu, memory) = match w.reserved {
        Some(r) => (
            format!(
                "{} of {} reserved, {} free",
                format_cpu(r.nano_cpus),
                format_cpu(w.total.nano_cpus),
                format_cpu(w.total.nano_cpus.saturating_sub(r.nano_cpus))
            ),
            format!(
                "{} of {} reserved, {} free",
                human(r.memory_bytes),
                human(w.total.memory_bytes),
                human(w.total.memory_bytes.saturating_sub(r.memory_bytes))
            ),
        ),
        None => (
            format!("{} total, reserved unknown", format_cpu(w.total.nano_cpus)),
            format!("{} total, reserved unknown", human(w.total.memory_bytes)),
        ),
    };
    let load = w.load.map_or_else(
        || "no load report".to_owned(),
        |l| {
            let busy = l
                .cpu_busy_pct
                .map_or_else(String::new, |b| format!("{b}% busy, "));
            format!(
                "cpu {busy}pressure {}%, io {}%, memory {}%, load {}.{:02}",
                l.cpu_pct,
                l.io_pct,
                l.memory_pct,
                l.load1_x100 / 100,
                l.load1_x100 % 100
            )
        },
    );
    let mut capacity = vec![
        pair("cpu", cpu),
        pair("memory", memory),
        pair("load", load),
        pair("held back", not_set(w.held_back.as_deref())),
        pair(
            "observed",
            format!("{} ago", ago(seen.now_ms.saturating_sub(w.observed_at_ms))),
        ),
    ];
    if seen.running.is_empty() {
        capacity.push(pair("passengers", "none running here".to_owned()));
    }
    for passenger in &seen.running {
        capacity.push(pair(
            "passenger",
            format!(
                "{} {} {}",
                short_id(passenger.id),
                passenger.state.as_str(),
                clean(&passenger.request.argv.join(" "), 120)
            ),
        ));
    }
    vec![
        ("Identity".to_owned(), identity),
        ("Eligibility".to_owned(), eligibility),
        ("Capacity and load".to_owned(), capacity),
        ("Config".to_owned(), config),
        ("Fleet limits".to_owned(), limits),
    ]
}

fn part_detail(
    part: Part,
    w: &BusInfo,
    drives: &[DriveLife],
) -> Vec<(String, Vec<(String, String)>)> {
    let hw = w.hardware.as_ref();
    let engine = w.engine.as_ref();
    let said = |pick: fn(&EngineInfo) -> Option<&String>| known(engine.and_then(pick));
    let pair = |k: &str, v: String| (k.to_owned(), v);
    let reserved = |part: Option<u64>, whole: u64, show: &dyn Fn(u64) -> String| {
        part.map_or_else(
            || format!("{} advertised, reserved unknown", show(whole)),
            |p| format!("{} of {} reserved", show(p), show(whole)),
        )
    };
    match part {
        Part::Root => Vec::new(),
        Part::Cpu => {
            let cpu = hw.and_then(|h| h.cpu.as_ref());
            vec![(
                "CPU detail".to_owned(),
                vec![
                    pair("model", known(cpu.and_then(|c| c.model.as_deref()))),
                    pair("cores", known(cpu.and_then(|c| c.cores))),
                    pair("threads", known(cpu.and_then(|c| c.threads))),
                    pair("arch", w.platform.arch.as_str().to_owned()),
                    pair(
                        "cpus",
                        reserved(
                            w.reserved.map(|r| r.nano_cpus),
                            w.total.nano_cpus,
                            &format_cpu,
                        ),
                    ),
                ],
            )]
        }
        Part::Memory => {
            let memory = hw.and_then(|h| h.memory.as_ref());
            vec![(
                "Memory detail".to_owned(),
                vec![
                    pair("size", human(memory_bytes(w, hw))),
                    pair("type", memory_kind(w, hw)),
                    pair("slots", known(memory_slots(hw))),
                    pair(
                        "speed",
                        known(memory.and_then(|m| m.mt_s).map(|s| format!("{s} MT/s"))),
                    ),
                    pair(
                        "for passengers",
                        reserved(
                            w.reserved.map(|r| r.memory_bytes),
                            w.total.memory_bytes,
                            &human,
                        ),
                    ),
                ],
            )]
        }
        Part::Gpus | Part::Gpu(_) => {
            let cards = hw.map_or(&[][..], |h| h.gpus.as_slice());
            let mut rows = Vec::new();
            for (n, card) in cards.iter().enumerate() {
                if matches!(part, Part::Gpu(i) if i != n) {
                    continue;
                }
                rows.push(pair(&format!("gpu{n} model"), known(card.model.as_deref())));
                rows.push(pair(
                    &format!("gpu{n} VRAM"),
                    known(card.vram_bytes.map(human)),
                ));
            }
            if cards.is_empty() {
                rows.push(pair("model", "unknown".to_owned()));
                rows.push(pair("VRAM", "unknown".to_owned()));
            }
            rows.push(pair(
                "for passengers",
                format!("{} of {} reserved", w.gpus.reserved, w.gpus.total),
            ));
            rows.push(pair("problem", not_set(w.gpus.problem.as_deref())));
            rows.push(pair("health", not_set(w.gpus.unhealthy.as_deref())));
            vec![("GPU detail".to_owned(), rows)]
        }
        Part::Storage | Part::Disk(_) => {
            let mut rows = Vec::new();
            if let Some(hw) = hw {
                for (n, device) in hw.storage.iter().enumerate() {
                    if matches!(part, Part::Disk(i) if i != n) {
                        continue;
                    }
                    rows.push(pair(&clean(&device.name, 20), disk_summary(device, w, hw)));
                }
            }
            if rows.is_empty() {
                rows.push(pair("devices", "unknown".to_owned()));
            }
            let budget = w.disk.map(|d| {
                format!(
                    "budget {}, {} reserved",
                    d.budget.map_or_else(|| "not set".to_owned(), human),
                    human(d.reserved)
                )
            });
            rows.push(pair("depot may use", not_set(budget)));
            let mut sections = vec![("Storage detail".to_owned(), rows)];
            let devices = hw.map_or(&[][..], |h| h.storage.as_slice());
            for (n, device) in devices.iter().enumerate() {
                if matches!(part, Part::Disk(i) if i != n) {
                    continue;
                }
                let Some(drive) = drives.iter().find(|d| d.device == device.name) else {
                    continue;
                };
                let tb = |bytes: u64| format!("{:.1} TB", bytes as f64 / 1e12);
                let total = |bytes: Option<u64>, ops: Option<u64>| {
                    bytes.map(|b| match ops {
                        Some(ops) => format!("{}, {ops} operations", tb(b)),
                        None => tb(b),
                    })
                };
                let mut rows = Vec::new();
                if drive.kind != DriveKind::Virtual {
                    rows.push(pair(
                        "written",
                        known(total(drive.written_bytes, drive.write_ops)),
                    ));
                    rows.push(pair("read", known(total(drive.read_bytes, drive.read_ops))));
                    rows.push(pair(
                        "wear",
                        known(drive.wear_percent.map(|w| format!("{w}%"))),
                    ));
                    rows.push(pair(
                        "power on",
                        known(drive.power_on_hours.map(|h| format!("{h} h"))),
                    ));
                    rows.push(pair(
                        "health",
                        match drive.healthy {
                            Some(true) => "ok".to_owned(),
                            Some(false) => "FAILING".to_owned(),
                            None => "unknown".to_owned(),
                        },
                    ));
                    rows.push(pair(
                        "now",
                        drive.rate.as_ref().map_or_else(
                            || "not measured".to_owned(),
                            |r| {
                                format!(
                                    "read {:.1} MB/s write {:.1} MB/s, {} + {} ops/s",
                                    r.read_bytes_per_s as f64 / 1e6,
                                    r.write_bytes_per_s as f64 / 1e6,
                                    r.read_ops_per_s,
                                    r.write_ops_per_s
                                )
                            },
                        ),
                    ));
                    rows.push(pair(
                        "rated",
                        drive.rating_tbw_tb.map_or_else(
                            || "no rating".to_owned(),
                            |tbw| {
                                let from = if drive.rating_url.is_some() {
                                    "table"
                                } else {
                                    "config"
                                };
                                format!("{tbw} TB ({from})")
                            },
                        ),
                    ));
                }
                rows.push(pair("years left", drive.years_text()));
                if let Some(why) = drive.warning() {
                    rows.extend(
                        why.split("; ")
                            .map(|reason| pair("warning", reason.to_owned())),
                    );
                }
                sections.push((format!("{} lifetime", clean(&device.name, 20)), rows));
            }
            sections
        }
        Part::Network => vec![(
            "Network detail".to_owned(),
            vec![
                pair("address", said(|e| e.addr.as_ref())),
                pair(
                    "engine tunnel",
                    w.declared.as_ref().map_or_else(
                        || "unknown".to_owned(),
                        |d| if d.engine_tunnel { "yes" } else { "no" }.to_owned(),
                    ),
                ),
                pair(
                    "interfaces",
                    "unknown, the guard only sees its own container network".to_owned(),
                ),
            ],
        )],
        Part::Runtime => vec![(
            "Runtime detail".to_owned(),
            vec![
                pair("docker", said(|e| e.version.as_ref())),
                pair("os", said(|e| e.os.as_ref())),
                pair("kernel", known(hw.and_then(|h| h.kernel.as_deref()))),
                pair(
                    "arch",
                    known(
                        engine
                            .and_then(|e| e.arch.as_deref())
                            .or_else(|| hw.and_then(|h| h.arch.as_deref())),
                    ),
                ),
                pair(
                    "virtual",
                    if hw.is_some_and(|h| h.virtualized) {
                        on_host(w)
                    } else if hw.is_some() {
                        "no".to_owned()
                    } else {
                        "unknown".to_owned()
                    },
                ),
                pair("swarm role", said(|e| e.role.as_ref())),
                pair("swarm state", said(|e| e.state.as_ref())),
                pair("availability", said(|e| e.availability.as_ref())),
                pair(
                    "manager",
                    engine.map_or_else(|| "unknown".to_owned(), |e| not_set(e.manager.as_deref())),
                ),
            ],
        )],
    }
}

pub(crate) fn render(
    buf: &mut Buffer,
    full: Rect,
    view: &BusView,
    seen: &Seen<'_>,
    th: &Theme,
) -> Vec<Cut> {
    let area = centred(
        full,
        full.width.saturating_sub(8).max(40),
        full.height.saturating_sub(4).max(10),
    );
    view.area.set(area);
    view.rows.borrow_mut().clear();
    Clear.render(area, buf);
    let name = seen
        .bus
        .map_or_else(|| clean(&view.id, 40), |w| clean(w.display_name(), 40));
    let inner = panel(buf, area, &format!("Bus detail: {name}"), th.focus, th);
    let inner = Rect {
        x: inner.x + 1,
        width: inner.width.saturating_sub(2),
        ..inner
    };
    let (dim, fg) = (Style::new().fg(th.dim_text), Style::new().fg(th.fg));
    let foot = 1.min(inner.height);
    let body = Rect {
        height: inner.height - foot,
        ..inner
    };
    put(
        buf,
        Rect {
            y: inner.bottom() - foot,
            height: foot,
            ..inner
        },
        0,
        0,
        &clip(
            "Up/Down move  Enter or a click folds a branch  Left up  Esc close",
            usize::from(inner.width),
        ),
        dim,
    );
    let Some(w) = seen.bus else {
        put(
            buf,
            body,
            0,
            0,
            "this bus is no longer in the fleet's list",
            dim,
        );
        return Vec::new();
    };
    let tree_w = (body.width * 11 / 20).max(20).min(body.width);
    let left = Rect {
        width: tree_w,
        ..body
    };
    let right = Rect {
        x: body.x + tree_w + 2,
        width: body.width.saturating_sub(tree_w + 2),
        ..body
    };
    let mut cuts = Lines::new(left);
    for row in tree(w, &view.folded) {
        let line = cuts.next();
        if line.height == 0 {
            break;
        }
        let selected = row.part == view.at;
        let base = if selected {
            th.interact(Interact::Selected)
        } else {
            Style::new()
        };
        if selected {
            put(buf, line, 0, 0, &" ".repeat(usize::from(line.width)), base);
        }
        let mut x = put(buf, line, 0, 0, &row.prefix, base.fg(th.dim_text));
        let label = if row.branch && view.folded.contains(&row.part) {
            format!("{} +", row.label)
        } else {
            row.label.clone()
        };
        let label_w = if row.part == Part::Root {
            label.chars().count()
        } else {
            10
        };
        put(
            buf,
            line,
            x,
            0,
            &clip(&label, label_w),
            base.fg(th.fg).add_modifier(Modifier::BOLD),
        );
        x = x
            .saturating_add(u16::try_from(label_w).unwrap_or(u16::MAX))
            .saturating_add(1);
        let room = usize::from(line.width.saturating_sub(x));
        put(buf, line, x, 0, &clip(&row.summary, room), base.fg(th.fg));
        if row.summary.chars().count() > room && room > 0 {
            cuts.cuts.push(Cut {
                rect: Rect {
                    x: line.x + x,
                    width: line.width.saturating_sub(x),
                    ..line
                },
                text: row.summary.clone(),
                focus: false,
            });
        }
        view.rows.borrow_mut().push((line, row.part));
    }
    let mut detail = Lines::new(right);
    let sections = if view.at == Part::Root {
        root_detail(w, seen)
    } else {
        part_detail(view.at, w, seen.drives)
    };
    let key_w = 13usize;
    for (heading, pairs) in &sections {
        detail.line(buf, heading, th.focused());
        for (k, v) in pairs {
            let line = detail.next();
            put(buf, line, 0, 0, &clip(k, key_w), dim);
            let x = u16::try_from(key_w + 1).unwrap_or(u16::MAX);
            let room = usize::from(line.width.saturating_sub(x));
            let style = if k == "warning" {
                Style::new().fg(th.warn)
            } else {
                fg
            };
            put(buf, line, x, 0, &clip(v, room), style);
            if v.chars().count() > room && room > 0 {
                detail.cuts.push(Cut {
                    rect: Rect {
                        x: line.x + x,
                        width: line.width.saturating_sub(x),
                        ..line
                    },
                    text: v.clone(),
                    focus: false,
                });
            }
        }
    }
    let mut all = cuts.cuts;
    all.append(&mut detail.cuts);
    all
}
