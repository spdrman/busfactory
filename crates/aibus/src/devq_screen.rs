//! `busfactory --devq` with no action opens the devq screen (#421): the dashboard itself, started on
//! that screen. This file is where the binary joins the devq client to the screen in `aibus-tui`.

use std::io::IsTerminal;
use std::path::Path;
use std::sync::Arc;

use aibus_core::Redactor;
use aibus_devq_core::client::DevqClient;
use aibus_devq_core::config::{discover, DevqConfig};
use aibus_devq_core::outcome::exit;
use aibus_devq_core::{DevqError, ErrorCode};
use aibus_tui::devq::Setup;

/// The client of the configured pool. A config that does not load, or a pool this build cannot
/// reach, is what the screen shows instead.
fn client(config: Option<&Path>) -> Result<Arc<dyn DevqClient>, DevqError> {
    let config = DevqConfig::load(discover(config).as_deref())?;
    Err(DevqError::new(
        ErrorCode::NotImplemented,
        format!(
            "this build has no HTTP client for the coordinator at {} yet",
            config.client.url
        ),
    ))
}

/// What every dashboard gets, so `/devq` works there too.
pub fn setup(config: Option<&Path>, open: bool) -> Setup {
    Setup {
        client: client(config),
        open,
    }
}

pub fn open(config: Option<&Path>) -> u8 {
    if !std::io::stdout().is_terminal() {
        eprintln!("devq: the screen needs a terminal; `busfactory --devq list` and `workers` print the same");
        return exit::VALIDATION;
    }
    // A mistyped config is said here, before the terminal is taken over.
    if let Err(e) = DevqConfig::load(discover(config).as_deref()) {
        eprintln!("devq: {e}");
        return exit::VALIDATION;
    }
    let redactor = Redactor::new();
    let ran = crate::term::check_tui(std::env::var("TERM").ok().as_deref()).and_then(|()| {
        crate::tui::run(
            crate::cli::Global::default(),
            None,
            redactor.clone(),
            setup(config, true),
        )
    });
    match ran {
        Ok(code) => code,
        Err(e) => {
            eprintln!(
                "busfactory: {}",
                aibus_core::text::strip_ansi(&redactor.redact(&e.to_string()))
            );
            e.exit_code()
        }
    }
}
