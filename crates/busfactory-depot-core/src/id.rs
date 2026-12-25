//! Passenger and trip ids. UUID v7, so sorting by id is sorting by creation time.

use std::fmt;
use std::str::FromStr;

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use uuid::Uuid;

use crate::error::{DepotError, ErrorCode};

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

        /// The hyphenated UUID, the same text as in JSON.
        impl fmt::Display for $name {
            fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
                self.0.fmt(f)
            }
        }

        impl FromStr for $name {
            type Err = DepotError;
            fn from_str(s: &str) -> Result<Self, Self::Err> {
                Uuid::parse_str(s).map(Self).map_err(|_| {
                    DepotError::new(
                        ErrorCode::InvalidArgument,
                        format!(concat!("{:?} is not a ", $what, " id (a UUID)"), s),
                    )
                })
            }
        }
    };
}

id!(TicketId, "passenger");
id!(TripId, "trip");
