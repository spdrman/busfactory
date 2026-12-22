//! `busfactory --devq` with no action opens the devq screen (#421): the dashboard itself, started on
//! that screen. This file is where the binary joins the devq client to the screen in `busfactory-tui`.

use std::io::IsTerminal;
use std::path::Path;
use std::sync::Arc;

use busfactory_core::Redactor;
use busfactory_devq::reload::ReloadingClient;
use busfactory_devq_core::client::DevqClient;
use busfactory_devq_core::config::{discover, DevqConfig};
use busfactory_devq_core::outcome::exit;
use busfactory_tui::devq::Setup;

/// What every dashboard gets, so `/devq` works there too. The client is the configured pool's;
/// a config that does not load or names no token is what the screen shows instead.
pub fn setup(config: Option<&Path>, coordinator: Option<&str>, open: bool) -> Setup {
    let client: Arc<dyn DevqClient> = Arc::new(ReloadingClient::new(config, coordinator));
    Setup {
        client: Ok(client),
        open,
    }
}

pub fn open(config: Option<&Path>, coordinator: Option<&str>) -> u8 {
    if !std::io::stdout().is_terminal() {
        eprintln!("devq: the screen needs a terminal; `busfactory --devq list` and `workers` print the same");
        return exit::VALIDATION;
    }
    // A mistyped config is said here, before the terminal is taken over.
    if let Err(e) = DevqConfig::load(discover(config).as_deref()).and_then(|c| match coordinator {
        Some(name) => c.select(name),
        None => Ok(c),
    }) {
        eprintln!("devq: {e}");
        return exit::VALIDATION;
    }
    let redactor = Redactor::new();
    let ran = crate::term::check_tui(std::env::var("TERM").ok().as_deref()).and_then(|()| {
        crate::tui::run(
            crate::cli::Global::default(),
            None,
            redactor.clone(),
            setup(config, coordinator, true),
        )
    });
    match ran {
        Ok(code) => code,
        Err(e) => {
            eprintln!(
                "busfactory: {}",
                busfactory_core::text::strip_ansi(&redactor.redact(&e.to_string()))
            );
            e.exit_code()
        }
    }
}
