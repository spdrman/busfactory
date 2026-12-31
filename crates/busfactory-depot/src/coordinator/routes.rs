use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::sync::Arc;

use busfactory_depot_core::config::DepotConfig;
use busfactory_depot_core::driver::{Driver, DriverError};
use busfactory_depot_core::request::DRIVER_LABEL;
use busfactory_depot_core::{Availability, BusInfo, DepotError, ErrorCode, PassengerState, TripId};

use super::{lock, Coordinator};
use crate::store;

#[derive(Default)]
pub(super) struct Routes {
    bus: HashMap<String, String>,
    service: HashMap<String, String>,
    down: BTreeMap<String, String>,
    last: HashMap<String, Vec<BusInfo>>,
}

pub(super) fn assigned_driver<'a>(config: &'a DepotConfig, bus: &str, fleet: &'a str) -> &'a str {
    config
        .buses
        .iter()
        .find(|(name, _)| name.eq_ignore_ascii_case(bus))
        .and_then(|(_, bus)| bus.driver.as_deref())
        .unwrap_or(fleet)
}

impl Coordinator {
    pub(super) fn driver_named(&self, name: &str) -> &Arc<dyn Driver> {
        self.drivers
            .get(name)
            .unwrap_or_else(|| &self.drivers[&self.fleet_driver])
    }

    pub(super) fn bus_driver_name(&self, bus: &str) -> String {
        lock(&self.routes)
            .bus
            .get(bus)
            .cloned()
            .unwrap_or_else(|| assigned_driver(&self.config(), bus, &self.fleet_driver).to_string())
    }

    pub(super) fn bus_driver(&self, bus: &str) -> &Arc<dyn Driver> {
        self.driver_named(&self.bus_driver_name(bus))
    }

    pub(super) fn held_by(&self, service: &str, bus: Option<&str>) -> Option<String> {
        lock(&self.routes)
            .service
            .get(service)
            .cloned()
            .or_else(|| bus.map(|bus| self.bus_driver_name(bus)))
    }

    pub(super) fn service_driver_name(&self, service: &str) -> String {
        let bus = || {
            let (_, _, trip) = self.trip_behind(service).ok().flatten()?;
            self.bus_of(trip.parse::<TripId>().ok()?)
        };
        self.held_by(service, None)
            .or_else(|| bus().map(|bus| self.bus_driver_name(&bus)))
            .unwrap_or_else(|| self.fleet_driver.clone())
    }

    pub(super) fn service_driver(&self, service: &str) -> &Arc<dyn Driver> {
        self.driver_named(&self.service_driver_name(service))
    }

    pub(super) fn set_services(&self, driver: &str, listed: Vec<String>) {
        let mut routes = lock(&self.routes);
        routes.service.retain(|_, held| held != driver);
        routes.service.extend(
            listed
                .into_iter()
                .map(|service| (service, driver.to_string())),
        );
    }

    pub(super) fn remember_service(&self, driver: &str, service: String) {
        lock(&self.routes)
            .service
            .insert(service, driver.to_string());
    }

    pub(super) fn note_unreachable(&self, unreachable: &[(String, DriverError, bool)]) {
        lock(&self.routes).down = unreachable
            .iter()
            .map(|(name, e, _)| (name.clone(), e.message.clone()))
            .collect();
        let said = match unreachable {
            [] => None,
            [(_, e, _)] if self.drivers.len() == 1 => Some(e.message.clone()),
            many => Some(
                many.iter()
                    .map(|(name, e, _)| format!("driver {name}: {}", e.message))
                    .collect::<Vec<_>>()
                    .join("; "),
            ),
        };
        self.set_backend_error(said);
    }

    pub(super) fn unreachable_drivers(&self) -> BTreeMap<String, String> {
        lock(&self.routes).down.clone()
    }

    pub(super) fn requires_unreachable(&self, requires: &[String]) -> Option<(String, String)> {
        let routes = lock(&self.routes);
        requires.iter().find_map(|label| {
            let driver = label.strip_prefix(DRIVER_LABEL)?;
            Some((driver.to_string(), routes.down.get(driver)?.clone()))
        })
    }

    pub(super) fn refuse_busy_moves(&self, next: &DepotConfig) -> Result<(), DepotError> {
        let current = self.config();
        let fleet = self.fleet_driver.as_str();
        let moves: Vec<(&String, &str, &str)> = current
            .buses
            .keys()
            .chain(next.buses.keys())
            .collect::<BTreeSet<_>>()
            .into_iter()
            .map(|bus| {
                (
                    bus,
                    assigned_driver(&current, bus, fleet),
                    assigned_driver(next, bus, fleet),
                )
            })
            .filter(|(_, from, to)| from != to)
            .collect();
        if let Some((bus, _, to)) = moves
            .iter()
            .find(|(_, _, to)| !self.drivers.contains_key(*to))
        {
            return Err(DepotError::new(
                ErrorCode::InvalidConfig,
                format!("buses.{bus}.driver names {to:?}, which this coordinator was started without: restart it with the driver in the config"),
            ));
        }
        if moves.is_empty() {
            return Ok(());
        }
        let outstanding: Vec<PassengerState> = PassengerState::ALL
            .into_iter()
            .filter(|state| state.is_outstanding())
            .collect();
        let records = store::in_states(&*self.readers.get()?, &outstanding)?;
        let seen = lock(&self.seen_buses).clone();
        for (bus, from, to) in moves {
            let on_it = |id: &str| {
                id.eq_ignore_ascii_case(bus)
                    || seen
                        .iter()
                        .any(|w| w.id == id && w.hostname.eq_ignore_ascii_case(bus))
            };
            let trips: Vec<String> = records
                .iter()
                .filter(|r| r.passenger.trip.bus_id.as_deref().is_some_and(on_it))
                .map(|r| r.passenger.trip.id.to_string())
                .collect();
            if !trips.is_empty() {
                return Err(DepotError::new(
                    ErrorCode::InvalidState,
                    format!(
                        "buses.{bus}.driver would move {bus} from {from} to {to} while trips are outstanding on it ({}): drain it, wait, change the driver, check it in",
                        trips.join(", ")
                    ),
                ));
            }
        }
        Ok(())
    }

    pub(super) fn named_error(&self, driver: &str, mut error: DriverError) -> DriverError {
        if self.drivers.len() > 1 {
            error.message = format!("driver {driver}: {}", error.message);
        }
        error
    }

    pub(super) fn own_buses(&self, driver: &str, mut buses: Vec<BusInfo>) -> Vec<BusInfo> {
        if self.drivers.len() > 1 {
            let config = self.config();
            buses.retain(|bus| {
                assigned_driver(&config, &bus.hostname, &self.fleet_driver) == driver
                    || assigned_driver(&config, &bus.id, &self.fleet_driver) == driver
            });
        }
        let mut routes = lock(&self.routes);
        for bus in &mut buses {
            bus.driver = Some(driver.to_string());
            routes.bus.insert(bus.id.clone(), driver.to_string());
        }
        routes.last.insert(driver.to_string(), buses.clone());
        buses
    }

    pub(super) fn parked_buses(&self, driver: &str, why: &str) -> Vec<BusInfo> {
        let mut buses = lock(&self.routes)
            .last
            .get(driver)
            .cloned()
            .unwrap_or_default();
        for bus in &mut buses {
            bus.availability = Availability::Unknown;
            bus.availability_reason = Some(format!("driver {driver} is unreachable: {why}"));
        }
        buses
    }

    pub(super) async fn merged_buses(&self) -> Result<Vec<BusInfo>, DriverError> {
        let mut merged = Vec::new();
        for (name, driver) in &self.drivers {
            let buses = driver
                .buses()
                .await
                .map_err(|e| self.named_error(name, e))?;
            merged.extend(self.own_buses(name, buses));
        }
        Ok(merged)
    }

    pub(super) async fn visible_buses(&self) -> Result<Vec<BusInfo>, DriverError> {
        let mut merged = Vec::new();
        let mut failed = Vec::new();
        for (name, driver) in &self.drivers {
            match driver.buses().await {
                Ok(buses) => merged.extend(self.own_buses(name, buses)),
                Err(e) => failed.push((name, e)),
            }
        }
        if let (true, Some((name, e))) = (failed.len() == self.drivers.len(), failed.first()) {
            return Err(self.named_error(name, e.clone()));
        }
        for (name, e) in failed {
            merged.extend(self.parked_buses(name, &e.message));
        }
        Ok(merged)
    }
}
