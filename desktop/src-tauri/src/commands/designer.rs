//! The workflow designer (#309).

use busfactory_bridge::designer::Designer;

/// One `DesignerRequest` as JSON in, one `DesignerResponse` as JSON out. A request names a
/// workflow by scope and name, never a path.
#[tauri::command(async)]
pub fn designer(state: tauri::State<'_, Designer>, request: String) -> String {
    state.handle_json(&request)
}
