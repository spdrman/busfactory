//! Every command the webview can call. One module per area; keep the list sorted.

pub mod artifact;
pub mod bridge;
pub mod controls;
pub mod designer;
pub mod fixture;

pub fn handler() -> impl Fn(tauri::ipc::Invoke) -> bool + Send + Sync + 'static {
    tauri::generate_handler![
        artifact::artifact_open,
        bridge::bridge,
        controls::provider_overview,
        controls::provider_probe,
        controls::journey_cancel,
        controls::run_overview,
        controls::journey_resume,
        controls::route_start,
        designer::designer,
        fixture::fixture_start
    ]
}
