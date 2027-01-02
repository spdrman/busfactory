//! depot's host side (#409): what `busfactory depot` runs. The coordinator (#412), the Swarm
//! backend (#413) and the HTTP client land here; the types they speak are in `busfactory-depot-core`.
#![forbid(unsafe_code)]

pub mod audit;
pub mod auth;
pub mod backup;
mod backup_cli;
pub mod bench;
pub mod bootstrap;
pub mod buses;
pub mod cleanup;
#[cfg(feature = "driver-swarm")]
pub mod cleanup_docker;
pub mod cli;
pub mod client;
pub mod commands;
pub mod connect;
pub mod coordinator;
mod disk_probe;
pub mod doctor;
pub mod drivers;
pub mod executor;
pub mod fleet_report;
pub mod gpu_probe;
pub mod guard;
mod holdback;
pub mod images;
mod io_watch;
pub mod join;
mod journal_health;
mod lab_hosts;
pub mod pass_waits;
pub mod register;
pub mod registry_prune;
pub mod reload;
mod removal;
pub mod restart;
pub mod role_lease;
pub mod roster;
pub mod serve;
pub mod server;
pub mod setup;
pub mod setup_config;
mod state_move;
mod store;
#[cfg(feature = "driver-swarm")]
pub mod swarm;
pub mod trust;
pub mod tuning;
