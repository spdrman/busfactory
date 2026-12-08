//! The busfactory desktop host. Rust owns the data: every run the webview sees is read by
//! `aibus-bridge` and only its typed replies cross the IPC boundary. The webview cannot name a
//! file, a command, a program or a directory, and no credential or path is in what it gets. A kept
//! payload crosses only as a redacted page of one event (#311). What it can start is in `controls`.
//!
//! Commands live in `commands/<area>.rs`, one file per area, and are listed in
//! `commands/mod.rs`, `build.rs` and `capabilities/default.json`, each sorted.
#![forbid(unsafe_code)]

pub mod artifacts;
pub mod commands;
pub mod controls;
pub mod host;

pub fn run() {
    let paths = aibus_core::persist::paths::Paths::from_env()
        .expect("the busfactory desktop host needs a home directory");
    // The designer's project is where the app was started, when that directory has `.aibus`.
    let designed = std::env::current_dir()
        .ok()
        .filter(|d| aibus_core::persist::paths::project_dir(d).is_dir());
    eprintln!(
        "busfactory-desktop: tauri {}, webview {}",
        tauri::VERSION,
        tauri::webview_version().unwrap_or_else(|_| "unknown".into())
    );
    // The directory the app was started in is the project, as it is for the command.
    let project = std::env::current_dir().unwrap_or_else(|_| paths.state.clone());
    let beside = std::env::current_exe()
        .ok()
        .and_then(|p| p.parent().map(Into::into));
    let controls = controls::Controls::new(
        aibus_bridge::controls::Dirs {
            extensions: paths.data.join("extensions"),
            policy: paths.config.join("extension-policy.toml"),
            config: paths.config.clone(),
            project,
            runs: paths.state.join("workflow-runs"),
            worktrees: paths.cache.join("worktrees"),
        },
        controls::find_cli(beside, std::env::var_os("PATH")),
        paths.cache.join("desktop-launch"),
    );
    tauri::Builder::default()
        .manage(controls)
        .manage(host::Host::new(
            paths.state.join("traces"),
            paths.cache.join("desktop-fixture"),
        ))
        .manage(aibus_bridge::designer::Designer::new(
            designed,
            paths.config.clone(),
        ))
        .invoke_handler(commands::handler())
        .run(tauri::generate_context!())
        .expect("error while running the busfactory desktop host");
}
