#[path = "common/runner_rig.rs"]
mod rig;

use busfactory_depot::auth::Tokens;
use busfactory_depot_core::bus::BusLoad;
use rig::rig;

const CALM: BusLoad = BusLoad {
    cpu_pct: 1,
    io_pct: 2,
    memory_pct: 3,
    load1_x100: 4,
    cpu_busy_pct: None,
};

fn guard_token(rig: &rig::Rig) -> String {
    let path = rig
        .coordinator
        .config()
        .server
        .state_dir
        .join("guard.token");
    std::fs::read_to_string(path).unwrap().trim().to_owned()
}

#[tokio::test]
async fn the_guard_token_reports_load_and_nothing_else_667() {
    let rig = rig().await;
    let token = guard_token(&rig);
    let load = format!("{}/v1/buses/w1/load", rig.url);
    let ok = rig
        .send(
            reqwest::Method::POST,
            load,
            &token,
            serde_json::to_vec(&CALM).unwrap(),
        )
        .await;
    assert!(ok.is_success(), "{ok}");
    for path in ["buses", "queue", "fleet"] {
        let url = format!("{}/v1/{path}", rig.url);
        let status = rig
            .send(reqwest::Method::GET, url, &token, Vec::new())
            .await;
        assert!(status.is_client_error(), "{path}: {status}");
    }
}

#[test]
fn a_load_only_entry_is_not_a_caller_but_is_a_load_reporter_667() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("tokens.json");
    std::fs::write(
        &path,
        r#"{"tokens":[{"principal":"ci","token":"0123456789abcdef"},{"principal":"guard","token":"fedcba9876543210","load_only":true}]}"#,
    )
    .unwrap();
    #[cfg(unix)]
    std::fs::set_permissions(&path, std::os::unix::fs::PermissionsExt::from_mode(0o600)).unwrap();
    let tokens = Tokens::load(&path).unwrap();
    assert!(tokens.check(Some("Bearer fedcba9876543210")).is_err());
    assert!(tokens.reports_load(Some("Bearer fedcba9876543210")));
    assert!(!tokens.reports_load(Some("Bearer 0123456789abcdef")));
    assert!(tokens.check(Some("Bearer 0123456789abcdef")).is_ok());
}
