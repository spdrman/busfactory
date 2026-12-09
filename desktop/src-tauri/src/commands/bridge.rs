//! The read-only bridge (#306, #310).

use crate::host::{Host, Source};

/// One `busfactory_bridge::Request` as JSON in, one `Response` as JSON out. `source` picks between
/// the recorded runs and the fixture replay, so the webview never names a directory. Off the main
/// thread: the first read of a long run takes a while.
#[tauri::command(async)]
pub fn bridge(host: tauri::State<'_, Host>, source: Source, request: String) -> String {
    host.answer(source, &request)
}
