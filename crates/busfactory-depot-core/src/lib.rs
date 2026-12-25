//! depot's shared contracts (#411): what a passenger is, how it moves, and the two traits everything else
//! is written against. [`backend::Backend`] is what the coordinator drives (Swarm, or
//! [`fake::FakeBackend`]); [`client::DepotClient`] is what the CLI, the MCP tools and the screen call
//! (HTTP, or [`fake_client::FakeClient`]).
#![forbid(unsafe_code)]

pub mod api;
pub mod backend;
pub mod bus;
pub mod cache;
pub mod client;
pub mod clock;
pub mod config;
pub mod defaults;
pub mod drive_life;
pub mod error;
pub mod fake;
pub mod fake_client;
pub mod fallback;
pub mod fleet_watch;
pub mod hardware;
pub mod headroom;
pub mod id;
pub mod io_attribution;
pub mod journal_disk;
pub mod lab_host;
pub mod luggage;
pub mod outcome;
pub mod passenger;
pub mod probe;
pub mod report;
pub mod request;
pub mod resources;
pub mod seat_reservations;
pub mod seats;
pub mod slow_pass;
pub mod state;
pub mod toolchain;
pub mod tuning;

pub use bus::{Arch, Availability, BusInfo, GpuProbe, Gpus, LoadReport, Platform};
pub use error::{DepotError, ErrorCode};
pub use id::{TicketId, TripId};
pub use outcome::{OomEvidence, OutcomeKind, PassengerOutcome};
pub use passenger::{Blocker, BusFit, BusScore, PassengerStatus, Placement, TripStatus};
pub use request::{ParcelPattern, PassengerRequest, Priority};
pub use resources::ResourceRequest;
pub use state::PassengerState;
