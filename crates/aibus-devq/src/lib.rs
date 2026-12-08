//! devq's host side (#409): what `busfactory --devq` runs. The coordinator (#412), the Swarm
//! backend (#413) and the HTTP client land here; the types they speak are in `aibus-devq-core`.
#![forbid(unsafe_code)]

pub mod cli;
pub mod swarm;
