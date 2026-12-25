//! `busfactory depot` with no action opens the depot screen (#421): the dashboard itself, started on
//! that screen. This file is where the binary joins the depot client to the screen in `busfactory-tui`.

use std::io::IsTerminal;
use std::path::Path;
use std::sync::Arc;

use busfactory_core::Redactor;
use busfactory_depot::reload::ReloadingClient;
use busfactory_depot_core::client::DepotClient;
use busfactory_depot_core::config::{discover, DepotConfig};
use busfactory_depot_core::outcome::exit;
use busfactory_tui::depot::Setup;

/// What every dashboard gets, so `/depot` works there too. The client is the configured fleet's;
/// a config that does not load or names no token is what the screen shows instead.
pub fn setup(config: Option<&Path>, coordinator: Option<&str>, open: bool) -> Setup {
    let client: Arc<dyn DepotClient> = Arc::new(ReloadingClient::new(config, coordinator));
    Setup {
        client: Ok(client),
        open,
    }
}

pub fn open(config: Option<&Path>, coordinator: Option<&str>) -> u8 {
    if !std::io::stdout().is_terminal() {
        eprintln!("depot: the screen needs a terminal; `busfactory depot passengers` and `buses` print the same");
        return exit::VALIDATION;
    }
    // A mistyped config is said here, before the terminal is taken over.
    if let Err(e) = DepotConfig::load(discover(config).as_deref()).and_then(|c| match coordinator {
        Some(name) => c.select(name),
        None => Ok(c),
    }) {
        eprintln!("depot: {e}");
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
