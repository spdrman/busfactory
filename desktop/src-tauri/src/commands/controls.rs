//! Providers and runtime controls (#312). Each command takes ids and text only: no program, no
//! argument vector and no directory comes from the webview.

use busfactory_bridge::controls::{self, ControlsDto, ProbeDto, ProvidersDto};

use crate::controls::{Answer, Controls};

#[tauri::command(async)]
pub fn provider_overview(host: tauri::State<'_, Controls>) -> ProvidersDto {
    controls::providers(&host.dirs)
}

#[tauri::command]
pub async fn provider_probe(
    host: tauri::State<'_, Controls>,
    id: String,
) -> Result<ProbeDto, String> {
    Ok(host.probe(&id).await)
}

#[tauri::command(async)]
pub fn journey_cancel(host: tauri::State<'_, Controls>, journey: String) -> Result<(), String> {
    host.cancel(&journey)
}

#[tauri::command(async)]
pub fn run_overview(host: tauri::State<'_, Controls>) -> ControlsDto {
    host.overview()
}

#[tauri::command(async)]
pub fn journey_resume(
    host: tauri::State<'_, Controls>,
    journey: String,
    answer: Option<Answer>,
) -> Result<(), String> {
    host.resume(&journey, answer)
}

#[tauri::command(async)]
pub fn route_start(
    host: tauri::State<'_, Controls>,
    route: String,
    task: String,
) -> Result<(), String> {
    host.start(&route, &task)
}
