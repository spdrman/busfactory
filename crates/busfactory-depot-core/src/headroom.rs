use std::collections::HashMap;

use serde::{Deserialize, Serialize};

use crate::request::PassengerRequest;

pub const CLASS_BACKOFF_MS: u64 = 24 * 60 * 60 * 1000;
pub const BUS_BACKOFF_MS: u64 = 60 * 60 * 1000;

pub fn gap(request: &PassengerRequest) -> u64 {
    request
        .resources
        .memory_bytes
        .saturating_sub(request.seat_reservation().memory_bytes)
}

pub fn fits(available: u64, held: u64, gap: u64) -> bool {
    held.saturating_add(gap) <= available
}

pub fn wait(
    bus: &str,
    backed_off_until: Option<String>,
    available: Option<u64>,
    held: u64,
    gap: u64,
) -> Option<String> {
    if let Some(until) = backed_off_until {
        return Some(format!(
            "{bus} takes no overcommit until {until} after a memory kill"
        ));
    }
    let Some(available) = available else {
        return Some(format!(
            "{bus} sends no memory reading, so it takes no overcommitted passenger (run depot probe there)"
        ));
    };
    (!fits(available, held, gap)).then(|| {
        let gib = |bytes: u64| format!("{:.1}GiB", bytes as f64 / (1u64 << 30) as f64);
        format!(
            "{bus} lacks memory headroom: {} available, {} needed for the overcommitted passengers there and this one",
            gib(available),
            gib(held.saturating_add(gap))
        )
    })
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Trip {
    pub class: String,
    pub bus: String,
    pub passenger: String,
    pub why: String,
    pub class_until_ms: u64,
    pub bus_until_ms: u64,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Backoff {
    classes: HashMap<String, u64>,
    buses: HashMap<String, u64>,
}

impl Backoff {
    pub fn apply(&mut self, trip: &Trip) {
        let class = self.classes.entry(trip.class.clone()).or_default();
        *class = (*class).max(trip.class_until_ms);
        let bus = self.buses.entry(trip.bus.clone()).or_default();
        *bus = (*bus).max(trip.bus_until_ms);
    }

    pub fn class_held(&self, class: &str, now_ms: u64) -> bool {
        self.classes.get(class).is_some_and(|until| *until > now_ms)
    }

    pub fn bus_until(&self, bus: &str, now_ms: u64) -> Option<u64> {
        self.buses.get(bus).copied().filter(|until| *until > now_ms)
    }
}
