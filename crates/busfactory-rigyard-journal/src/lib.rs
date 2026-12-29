#![forbid(unsafe_code)]

pub mod canon;
pub mod classify;
pub mod error;
#[cfg(feature = "depot-import")]
pub mod import;
pub mod journal;
pub mod schema;
pub mod validate;

pub use error::{Error, Result};
pub use journal::Journal;
