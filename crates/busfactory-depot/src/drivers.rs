use std::sync::Arc;

use busfactory_depot_core::config::DepotConfig;
use busfactory_depot_core::driver::Driver;
use busfactory_depot_core::DepotError;

use crate::cleanup::{BusDocker, Janitor};

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct FleetService {
    pub name: String,
    pub running: u32,
    pub failed: Vec<String>,
}

#[cfg(feature = "driver-swarm")]
pub use crate::swarm::SwarmDriver as Local;

#[cfg(not(feature = "driver-swarm"))]
pub struct Local;

#[cfg(not(feature = "driver-swarm"))]
impl Local {
    fn none() -> busfactory_depot_core::driver::DriverError {
        busfactory_depot_core::driver::DriverError::new(
            busfactory_depot_core::driver::DriverErrorKind::Unavailable,
            "this build has no driver compiled in",
        )
    }

    pub async fn health(&self) -> Result<String, busfactory_depot_core::driver::DriverError> {
        Err(Self::none())
    }

    pub async fn sweep(
        &self,
    ) -> Result<
        Vec<busfactory_depot_core::driver::Leftover>,
        busfactory_depot_core::driver::DriverError,
    > {
        Ok(Vec::new())
    }

    pub async fn fleet_services(
        &self,
    ) -> Result<Vec<FleetService>, busfactory_depot_core::driver::DriverError> {
        Ok(Vec::new())
    }

    pub async fn explained_buses(
        &self,
    ) -> Result<
        Vec<(busfactory_depot_core::BusInfo, Vec<String>)>,
        busfactory_depot_core::driver::DriverError,
    > {
        Ok(Vec::new())
    }

    pub async fn check_image(
        &self,
        _reference: &str,
    ) -> Result<(), busfactory_depot_core::driver::DriverError> {
        Ok(())
    }
}

#[cfg(feature = "driver-swarm")]
pub fn local(config: &DepotConfig) -> Local {
    Local::new(None, &config.fleet.name, &config.fleet.node_label)
        .with_reserve(config.server_reserve().ok().flatten().unwrap_or_default())
        .with_manager_takes_passengers(config.fleet.manager_takes_passengers)
        .with_bus_roles(config.bus_roles())
}

#[cfg(not(feature = "driver-swarm"))]
pub fn local(_config: &DepotConfig) -> Local {
    Local
}

pub fn registry(config: &DepotConfig) -> Result<Vec<Arc<dyn Driver>>, DepotError> {
    type Make = fn(&DepotConfig) -> Result<Arc<dyn Driver>, DepotError>;
    let compiled: &[(&str, Make)] = &[
        #[cfg(feature = "driver-swarm")]
        ("swarm", build),
    ];
    let wanted: std::collections::BTreeSet<&str> = config
        .buses
        .values()
        .filter_map(|bus| bus.driver.as_deref())
        .chain([config.fleet_driver()])
        .collect();
    wanted
        .into_iter()
        .map(
            |wanted| match compiled.iter().find(|(name, _)| *name == wanted) {
                Some((_, make)) => make(config),
                None => Err(DepotError::new(
                    busfactory_depot_core::ErrorCode::InvalidConfig,
                    format!(
                    "driver {wanted:?} is not in this build: it needs the driver-{wanted} feature"
                ),
                )),
            },
        )
        .collect()
}

#[cfg(feature = "driver-swarm")]
fn build(config: &DepotConfig) -> Result<Arc<dyn Driver>, DepotError> {
    Ok(Arc::new(
        crate::swarm::SwarmDriver::new(None, &config.fleet.name, &config.fleet.node_label)
            .with_reserve(config.server_reserve()?.unwrap_or_default())
            .with_manager_takes_passengers(config.fleet.manager_takes_passengers)
            .with_bus_roles(config.bus_roles())
            .with_bus_engines(config.fleet.bus_engines.clone())
            .with_call_timeout(std::time::Duration::from_millis(
                config.limits.docker_call_timeout_ms,
            ))
            .with_stale_limit(std::time::Duration::from_secs(
                config.limits.manager_stale_seconds,
            )),
    ))
}

#[cfg(feature = "driver-swarm")]
pub fn card_query(image: &str) -> Option<Box<dyn crate::gpu_probe::CardQuery>> {
    Some(Box::new(crate::gpu_probe::DockerCards {
        image: image.to_string(),
    }))
}

#[cfg(not(feature = "driver-swarm"))]
pub fn card_query(_image: &str) -> Option<Box<dyn crate::gpu_probe::CardQuery>> {
    None
}

#[cfg(feature = "driver-swarm")]
pub fn janitor(config: &DepotConfig) -> Result<Option<Janitor>, DepotError> {
    crate::cleanup_docker::janitor(config)
}

#[cfg(not(feature = "driver-swarm"))]
pub fn janitor(_config: &DepotConfig) -> Result<Option<Janitor>, DepotError> {
    Ok(None)
}

#[cfg(feature = "driver-swarm")]
pub fn engine(hostname: &str, url: &str, fleet: &str) -> Option<Arc<dyn BusDocker>> {
    let urls = std::collections::BTreeMap::from([(hostname.to_string(), url.to_string())]);
    crate::cleanup_docker::connect(&urls, fleet)
        .ok()?
        .remove(hostname)
}

#[cfg(not(feature = "driver-swarm"))]
pub fn engine(_hostname: &str, _url: &str, _fleet: &str) -> Option<Arc<dyn BusDocker>> {
    None
}
