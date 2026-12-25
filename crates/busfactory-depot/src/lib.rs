//! depot's host side (#409): what `busfactory depot` runs. The coordinator (#412), the Swarm
//! backend (#413) and the HTTP client land here; the types they speak are in `busfactory-depot-core`.
#![forbid(unsafe_code)]

pub mod audit;
pub mod auth;
pub mod bench;
pub mod backup;
pub mod bootstrap;
pub mod cleanup;
pub mod cleanup_docker;
pub mod cli;
pub mod client;
pub mod commands;
pub mod executor;
pub mod connect;
pub mod coordinator;
pub mod buses;
pub mod fleet_report;
pub mod images;
mod backup_cli;
mod disk_probe;
pub mod join;
pub mod doctor;
mod io_watch;
mod journal_health;
mod lab_hosts;
pub mod gpu_probe;
pub mod guard;
mod holdback;
pub mod register;
pub mod role_lease;
pub mod roster;
pub mod reload;
mod removal;
pub mod restart;
pub mod serve;
pub mod server;
pub mod setup;
pub mod setup_config;
mod state_move;
mod store;
pub mod swarm;
mod tuning;
pub mod trust;
