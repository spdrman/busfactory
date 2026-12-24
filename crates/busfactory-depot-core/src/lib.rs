//! depot's shared contracts (#411): what a job is, how it moves, and the two traits everything else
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
pub mod job;
pub mod journal_disk;
pub mod lab_host;
pub mod outcome;
pub mod pool_watch;
pub mod probe;
pub mod report;
pub mod reservations;
pub mod request;
pub mod resources;
pub mod slow_pass;
pub mod snapshot;
pub mod state;
pub mod tuning;
pub mod toolchain;
pub mod worker;

pub use error::{DepotError, ErrorCode};
pub use id::{AttemptId, JobId};
pub use job::{AttemptStatus, Blocker, JobStatus, NodeFit, NodeScore, Placement};
pub use outcome::{JobOutcome, OomEvidence, OutcomeKind};
pub use request::{ArtifactPattern, JobRequest, Priority};
pub use resources::ResourceRequest;
pub use state::JobState;
pub use worker::{Arch, Availability, GpuProbe, Gpus, LoadReport, Platform, WorkerInfo};
