//! Job and attempt ids. UUID v7, so sorting by id is sorting by creation time.

use std::fmt;
use std::str::FromStr;

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use uuid::Uuid;

use crate::error::{DevqError, ErrorCode};

macro_rules! id {
    ($name:ident, $what:literal) => {
        #[derive(
            Clone,
            Copy,
            Debug,
            PartialEq,
            Eq,
            PartialOrd,
            Ord,
            Hash,
            Serialize,
            Deserialize,
            JsonSchema,
        )]
        #[serde(transparent)]
        pub struct $name(#[schemars(with = "String")] pub Uuid);

        impl $name {
            /// A fresh id, ordered after every id made earlier in this process.
            #[allow(clippy::new_without_default)]
            pub fn new() -> Self {
                Self(Uuid::now_v7())
            }
        }

        /// 32 hex digits, no hyphens: it goes into Swarm service names, which stop at 63 characters.
        impl fmt::Display for $name {
            fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
                write!(f, "{}", self.0.simple())
            }
        }

        impl FromStr for $name {
            type Err = DevqError;
            fn from_str(s: &str) -> Result<Self, Self::Err> {
                Uuid::parse_str(s).map(Self).map_err(|_| {
                    DevqError::new(
                        ErrorCode::InvalidArgument,
                        format!(concat!("{:?} is not a ", $what, " id (32 hex digits)"), s),
                    )
                })
            }
        }
    };
}

id!(JobId, "job");
id!(AttemptId, "attempt");
