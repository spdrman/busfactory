//! devq's host side (#409): what `busfactory --devq` runs. The coordinator (#412), the Swarm
//! backend (#413) and the HTTP client land here; the types they speak are in `busfactory-devq-core`.
#![forbid(unsafe_code)]

pub mod auth;
pub mod cli;
pub mod client;
pub mod commands;
pub mod coordinator;
mod doctor;
pub mod gpu_probe;
pub mod serve;
pub mod register;
pub mod server;
mod store;
pub mod swarm;
