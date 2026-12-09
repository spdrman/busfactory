//! Every command the webview can call. One module per area; keep the list sorted.

pub mod artifact;
pub mod bridge;
pub mod designer;
pub mod fixture;

pub fn handler() -> impl Fn(tauri::ipc::Invoke) -> bool + Send + Sync + 'static {
    tauri::generate_handler![
        artifact::artifact_open,
        bridge::bridge,
        designer::designer,
        fixture::fixture_start
    ]
}
