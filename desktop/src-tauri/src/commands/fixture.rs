//! The labelled fixture replay, until a live run path exists.

use std::time::Duration;

use crate::host::{Host, Replay};

/// Starts the compiled-in capture again as a new run under the fixture source. It takes no
/// argument: the webview picks nothing.
#[tauri::command(async)]
pub fn fixture_start(host: tauri::State<'_, Host>) -> Result<Replay, String> {
    host.start_fixture(Duration::from_millis(150))
        .map_err(|e| format!("the fixture replay did not start: {e}"))
}
