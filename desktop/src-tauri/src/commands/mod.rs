pub mod artifact;
pub mod bridge;
pub mod controls;
pub mod designer;
pub mod fixture;

pub fn handler() -> impl Fn(tauri::ipc::Invoke) -> bool + Send + Sync + 'static {
    tauri::generate_handler![
        artifact::artifact_open,
        bridge::bridge,
        controls::journey_cancel,
        controls::journey_overview,
        controls::journey_resume,
        controls::provider_overview,
        controls::provider_probe,
        controls::route_start,
        designer::designer,
        fixture::fixture_start
    ]
}
