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
pub fn run_cancel(host: tauri::State<'_, Controls>, run: String) -> Result<(), String> {
    host.cancel(&run)
}

#[tauri::command(async)]
pub fn run_overview(host: tauri::State<'_, Controls>) -> ControlsDto {
    host.overview()
}

#[tauri::command(async)]
pub fn workflow_resume(
    host: tauri::State<'_, Controls>,
    run: String,
    answer: Option<Answer>,
) -> Result<(), String> {
    host.resume(&run, answer)
}

#[tauri::command(async)]
pub fn workflow_start(
    host: tauri::State<'_, Controls>,
    workflow: String,
    task: String,
) -> Result<(), String> {
    host.start(&workflow, &task)
}
