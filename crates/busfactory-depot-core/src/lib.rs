//! depot's shared contracts (#411): what a passenger is, how it moves, and the two traits everything else
//! is written against. [`backend::Backend`] is what the coordinator drives (Swarm, or
//! [`fake::FakeBackend`]); [`client::DepotClient`] is what the CLI, the MCP tools and the screen call
//! (HTTP, or [`fake_client::FakeClient`]).
#![forbid(unsafe_code)]

pub mod api;
pub mod backend;
pub mod cache;
pub mod client;
pub mod clock;
pub mod config;
pub mod defaults;
pub mod error;
pub mod fake;
pub mod fake_client;
pub mod hardware;
pub mod headroom;
pub mod id;
pub mod io_attribution;
pub mod passenger;
pub mod journal_disk;
pub mod lab_host;
pub mod outcome;
pub mod fleet_watch;
pub mod probe;
pub mod report;
pub mod seat_reservations;
pub mod request;
pub mod resources;
pub mod slow_pass;
pub mod luggage;
pub mod state;
pub mod tuning;
pub mod toolchain;
pub mod bus;

pub use error::{DepotError, ErrorCode};
pub use id::{TripId, TicketId};
pub use passenger::{TripStatus, Blocker, PassengerStatus, BusFit, BusScore, Placement};
pub use outcome::{PassengerOutcome, OomEvidence, OutcomeKind};
pub use request::{ParcelPattern, PassengerRequest, Priority};
pub use resources::ResourceRequest;
pub use state::PassengerState;
pub use bus::{Arch, Availability, GpuProbe, Gpus, LoadReport, Platform, BusInfo};
