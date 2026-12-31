use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};

use crate::bus::{Arch, Availability, BusInfo};
use crate::error::{DepotError, ErrorCode};

pub const REPEAT_WARN_MS: u64 = 1_800_000;

const NO_LABEL: &str = "no bus label";

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, schemars::JsonSchema)]
pub struct Degraded {
    pub hostname: String,
    pub why: Vec<String>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum BusEvent {
    Out {
        hostname: String,
        reasons: Vec<String>,
    },
    StillOut {
        hostname: String,
        reasons: Vec<String>,
    },
    OutByDesign {
        hostname: String,
        reasons: Vec<String>,
    },
    Back {
        hostname: String,
    },
}

#[derive(Debug, Default)]
pub struct BusWatch {
    pub quiet_coordinator_bus: bool,
    seen: BTreeMap<String, (bool, u64, Vec<String>)>,
}

fn reasons_of(bus: &BusInfo) -> Vec<String> {
    if bus.ineligible_reasons.is_empty() {
        vec!["ineligible".to_owned()]
    } else {
        bus.ineligible_reasons.clone()
    }
}

impl BusWatch {
    pub fn observe(&mut self, now_ms: u64, buses: &[BusInfo]) -> Vec<BusEvent> {
        let mut events = Vec::new();
        for bus in buses {
            let hostname = bus.hostname.clone();
            let by_design = self.quiet_coordinator_bus
                && bus.hosts_coordinator
                && bus.availability == Availability::Ready;
            match self.seen.get(&hostname).cloned() {
                None if bus.eligible => {
                    self.seen.insert(hostname, (true, now_ms, Vec::new()));
                }
                Some((true, ..)) if bus.eligible => {}
                None | Some((true, ..)) => {
                    let reasons = reasons_of(bus);
                    self.seen
                        .insert(hostname.clone(), (false, now_ms, reasons.clone()));
                    events.push(if by_design {
                        BusEvent::OutByDesign { hostname, reasons }
                    } else {
                        BusEvent::Out { hostname, reasons }
                    });
                }
                Some((false, ..)) if bus.eligible => {
                    self.seen
                        .insert(hostname.clone(), (true, now_ms, Vec::new()));
                    events.push(BusEvent::Back { hostname });
                }
                Some((false, said, last)) => {
                    let reasons = reasons_of(bus);
                    let changed = reasons != last;
                    if changed || (!by_design && now_ms.saturating_sub(said) >= REPEAT_WARN_MS) {
                        self.seen
                            .insert(hostname.clone(), (false, now_ms, reasons.clone()));
                        events.push(if by_design {
                            BusEvent::OutByDesign { hostname, reasons }
                        } else {
                            BusEvent::StillOut { hostname, reasons }
                        });
                    }
                }
            }
        }
        events
    }
}

pub fn degraded(expected: &[String], buses: &[BusInfo]) -> Vec<Degraded> {
    expected
        .iter()
        .filter_map(|name| {
            let found = buses.iter().find(|w| w.hostname.eq_ignore_ascii_case(name));
            let why = match found {
                None => vec!["not in the swarm".to_owned()],
                Some(w) => {
                    let mut why = if w.eligible {
                        Vec::new()
                    } else {
                        reasons_of(w)
                    };
                    match w.availability {
                        Availability::Ready => {}
                        Availability::Draining => why.push("drained or paused".into()),
                        Availability::Down => why.push("down".into()),
                        Availability::Unknown => why.push("state unknown".into()),
                    }
                    why
                }
            };
            (!why.is_empty()).then(|| Degraded {
                hostname: name.clone(),
                why,
            })
        })
        .collect()
}

pub fn labels_to_restore(expected: &[String], buses: &[BusInfo]) -> Vec<String> {
    buses
        .iter()
        .filter(|w| {
            expected
                .iter()
                .any(|name| w.hostname.eq_ignore_ascii_case(name))
        })
        .filter(|w| w.availability == Availability::Ready && !w.eligible)
        .filter(|w| {
            w.ineligible_reasons.len() == 1 && w.ineligible_reasons[0].starts_with(NO_LABEL)
        })
        .map(|w| w.hostname.clone())
        .collect()
}

pub fn guard_without_label(buses: &[BusInfo], guard_services: &[String]) -> Vec<String> {
    buses
        .iter()
        .filter(|w| w.ineligible_reasons.iter().any(|r| r.starts_with(NO_LABEL)))
        .filter(|w| guard_services.iter().any(|g| *g == format!("depot-guard-{}", w.hostname)))
        .map(|w| format!("{} has a guard service but no bus label, which is how a label lost after joining looks", w.hostname))
        .collect()
}

pub fn silent_buses(buses: &[BusInfo]) -> Vec<String> {
    buses
        .iter()
        .filter(|w| w.eligible && w.availability == Availability::Ready && w.load.is_none())
        .map(|w| {
            let build_first = match w.platform.arch {
                Arch::Arm64 => "when setup.toml lists no arm64 entry under [guard_images], build one first with tools/depot-guard-image.sh --push arm64 <registry> on an arm64 machine and put the digest it prints there, then ",
                Arch::Amd64 => "",
            };
            format!(
                "{} takes passengers but sent no load report in the last minute, so the pressure limits do not apply to it: {build_first}on the manager run busfactory depot guard update {}",
                w.hostname, w.hostname
            )
        })
        .collect()
}

pub fn without_expected(config: &str, name: &str) -> Result<String, DepotError> {
    let mut doc: toml_edit::DocumentMut = config
        .parse()
        .map_err(|e| DepotError::new(ErrorCode::InvalidConfig, format!("depot config: {e}")))?;
    let Some(list) = doc
        .get_mut("fleet")
        .and_then(toml_edit::Item::as_table_like_mut)
        .and_then(|fleet| fleet.get_mut("expected_buses"))
        .and_then(toml_edit::Item::as_array_mut)
    else {
        return Ok(config.to_owned());
    };
    let before = list.len();
    list.retain(|v| v.as_str().is_none_or(|n| !n.eq_ignore_ascii_case(name)));
    if list.len() == before {
        return Ok(config.to_owned());
    }
    Ok(doc.to_string())
}
