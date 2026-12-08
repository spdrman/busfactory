//! `busfactory --devq` with no action opens the devq screen (#421). This file is where the binary
//! joins the HTTP client to the screen in `aibus-tui`.

use std::path::Path;

pub fn open(_config: Option<&Path>) -> u8 {
    aibus_devq::cli::not_built("the devq screen")
}
