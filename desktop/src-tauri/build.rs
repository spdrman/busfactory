fn main() {
    tauri_build::try_build(tauri_build::Attributes::new().app_manifest(
        tauri_build::AppManifest::new().commands(&[
            "artifact_open",
            "bridge",
            "designer",
            "fixture_start",
            "journey_cancel",
            "journey_overview",
            "journey_resume",
            "provider_overview",
            "provider_probe",
            "route_start",
        ]),
    ))
    .expect("tauri build");
}
