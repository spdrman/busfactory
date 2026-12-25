#![forbid(unsafe_code)]

pub mod artifacts;
pub mod commands;
pub mod controls;
pub mod host;

use std::path::PathBuf;

use busfactory_bridge::controls::Dirs;
use busfactory_core::persist::paths::Paths;
use tauri::Url;

pub fn allowed_navigation(url: &Url, dev: bool) -> bool {
    matches!(
        (url.scheme(), url.host_str(), url.port()),
        ("tauri", Some("localhost"), None) | ("http" | "https", Some("tauri.localhost"), None)
    ) || (dev && url.as_str().starts_with("http://localhost:5173/"))
}

pub fn dirs(paths: &Paths, project: PathBuf) -> Dirs {
    Dirs {
        extensions: paths.data.join("extensions"),
        policy: paths.config.join("extension-policy.toml"),
        config: paths.config.clone(),
        project,
        runs: paths.state.join("route-runs"),
        worktrees: paths.cache.join("worktrees"),
    }
}

pub fn run() {
    let paths = busfactory_core::persist::paths::Paths::from_env()
        .expect("the busfactory desktop host needs a home directory");
    let designed = std::env::current_dir()
        .ok()
        .filter(|d| busfactory_core::persist::paths::project_dir(d).is_dir());
    eprintln!(
        "busfactory-desktop: tauri {}, webview {}",
        tauri::VERSION,
        tauri::webview_version().unwrap_or_else(|_| "unknown".into())
    );
    let project = std::env::current_dir().unwrap_or_else(|_| paths.state.clone());
    let beside = std::env::current_exe()
        .ok()
        .and_then(|p| p.parent().map(Into::into));
    let controls = controls::Controls::new(
        dirs(&paths, project),
        controls::find_cli(beside, std::env::var_os("PATH")),
        paths.cache.join("desktop-launch"),
    );
    tauri::Builder::default()
        .plugin(
            tauri::plugin::Builder::<tauri::Wry>::new("navigation-guard")
                .on_navigation(|_, url| allowed_navigation(url, tauri::is_dev()))
                .build(),
        )
        .manage(controls)
        .manage(host::Host::new(
            paths.state.join("traces"),
            paths.cache.join("desktop-fixture"),
        ))
        .manage(busfactory_bridge::designer::Designer::new(
            designed,
            paths.config.clone(),
        ))
        .invoke_handler(commands::handler())
        .run(tauri::generate_context!())
        .expect("error while running the busfactory desktop host");
}
