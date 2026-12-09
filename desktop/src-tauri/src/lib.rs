//! The busfactory desktop host. Rust owns the data: every run the webview sees is read by
//! `aibus-bridge` and only its typed replies cross the IPC boundary. The webview cannot name a
//! file, a command or a process, and no credential or path is in what it gets. A kept payload crosses only
//! as a redacted page of one event (#311).
//!
//! Commands live in `commands/<area>.rs`, one file per area, and are listed in
//! `commands/mod.rs`, `build.rs` and `capabilities/default.json`, each sorted.
#![forbid(unsafe_code)]

pub mod artifacts;
pub mod commands;
pub mod host;

pub fn run() {
    let paths = aibus_core::persist::paths::Paths::from_env()
        .expect("the busfactory desktop host needs a home directory");
    // The designer's project is where the app was started, when that directory has `.aibus`.
    let project = std::env::current_dir()
        .ok()
        .filter(|d| aibus_core::persist::paths::project_dir(d).is_dir());
    eprintln!(
        "busfactory-desktop: tauri {}, webview {}",
        tauri::VERSION,
        tauri::webview_version().unwrap_or_else(|_| "unknown".into())
    );
    tauri::Builder::default()
        .manage(host::Host::new(
            paths.state.join("traces"),
            paths.cache.join("desktop-fixture"),
        ))
        .manage(aibus_bridge::designer::Designer::new(
            project,
            paths.config.clone(),
        ))
        .invoke_handler(commands::handler())
        .run(tauri::generate_context!())
        .expect("error while running the busfactory desktop host");
}
