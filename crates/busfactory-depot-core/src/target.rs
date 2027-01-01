use std::collections::{BTreeMap, BTreeSet};

use crate::bus::{lender_of, BusInfo};
use crate::config::{asked_labels, Queue};
use crate::request::{PassengerRequest, BUS_LABEL, CPU_LABEL, DRIVER_LABEL};

pub fn target_of(
    request: &PassengerRequest,
    queues: &BTreeMap<String, Queue>,
    queue: &str,
    buses: &[BusInfo],
) -> String {
    let asked = asked_labels(queues, queue, &request.requires);
    let serving: Vec<&BusInfo> = buses
        .iter()
        .filter(|w| {
            w.eligible && (w.serves(queues, queue) || lender_of(queues, w, queue).is_some())
        })
        .collect();
    let arms = request.arms();
    let count = serving
        .iter()
        .filter(|w| {
            arms.iter()
                .any(|arm| w.could_fit(&arm.seat_reservation(), arm.platform, &asked, arm.gpus))
        })
        .count();
    let mut parts: Vec<String> = asked
        .iter()
        .map(|label| {
            [
                (BUS_LABEL, "bus"),
                (CPU_LABEL, "cpu"),
                (DRIVER_LABEL, "driver"),
            ]
            .iter()
            .find_map(|(prefix, word)| label.strip_prefix(prefix).map(|n| format!("{word} {n}")))
            .unwrap_or_else(|| format!("label {label}"))
        })
        .collect();
    let wanted: BTreeSet<_> = request.arches().into_iter().collect();
    let present: BTreeSet<_> = serving.iter().map(|w| w.platform.arch).collect();
    if !present.is_subset(&wanted) {
        let names: Vec<&str> = wanted.iter().map(|a| a.as_str()).collect();
        parts.push(names.join("/"));
    }
    if parts.is_empty() && count < serving.len() {
        parts.push("size".to_string());
    }
    if parts.is_empty() {
        let none = count == 0;
        return String::from(if none { "any (0 buses)" } else { "any" });
    }
    let buses = if count == 1 { "bus" } else { "buses" };
    format!("{} ({count} {buses})", parts.join(", "))
}
