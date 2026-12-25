use std::collections::BTreeMap;

use busfactory_depot_core::seats::{BusSeats, SeatHolder};
use busfactory_depot_core::BusInfo;

use super::{lock, Coordinator};

impl Coordinator {
    pub(super) fn seats(&self, buses: &[BusInfo]) -> BTreeMap<String, BusSeats> {
        let now = self.clock.now_ms();
        let placed = self.placed();
        let history = lock(&self.load_history);
        buses
            .iter()
            .filter_map(|bus| {
                let seats = BusSeats {
                    holders: placed
                        .iter()
                        .map(|r| &r.passenger)
                        .filter(|p| p.trip.bus_id.as_deref() == Some(bus.id.as_str()))
                        .map(|p| SeatHolder {
                            id: p.id,
                            driver: p.request.driver.clone(),
                            project: p.request.project.clone(),
                            cache_key: p.request.cache_key.clone(),
                            reserved: p.request.seat_reservation(),
                        })
                        .collect(),
                    measured: history.measured(&bus.id, now),
                };
                (!seats.holders.is_empty() || seats.measured.is_some())
                    .then(|| (bus.id.clone(), seats))
            })
            .collect()
    }
}
