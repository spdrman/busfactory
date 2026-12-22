//! devq's host side (#409): what `busfactory --devq` runs. The coordinator (#412), the Swarm
//! backend (#413) and the HTTP client land here; the types they speak are in `busfactory-devq-core`.
#![forbid(unsafe_code)]

pub mod auth;
pub mod bench;
pub mod bootstrap;
pub mod cleanup;
pub mod cleanup_docker;
pub mod cli;
pub mod client;
pub mod commands;
pub mod connect;
pub mod coordinator;
pub mod images;
pub mod join;
mod doctor;
pub mod serve;
pub mod register;
pub mod server;
pub mod setup;
mod store;
pub mod swarm;
pub mod trust;
