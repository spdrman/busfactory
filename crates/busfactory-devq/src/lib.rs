//! devq's host side (#409): what `busfactory --devq` runs. The coordinator (#412), the Swarm
//! backend (#413) and the HTTP client land here; the types they speak are in `busfactory-devq-core`.
#![forbid(unsafe_code)]

pub mod auth;
pub mod backup;
mod backup_cli;
pub mod bench;
pub mod bootstrap;
pub mod cleanup;
pub mod cleanup_docker;
pub mod cli;
pub mod client;
pub mod commands;
pub mod connect;
pub mod coordinator;
mod disk_probe;
pub mod doctor;
pub mod executor;
pub mod gpu_probe;
pub mod images;
pub mod join;
mod journal_health;
mod lab_hosts;
pub mod nodes;
pub mod register;
pub mod reload;
pub mod serve;
pub mod server;
pub mod setup;
pub mod setup_config;
mod store;
pub mod swarm;
pub mod trust;
mod tuning;
