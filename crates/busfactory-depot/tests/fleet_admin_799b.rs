#[path = "common/fleet_rig.rs"]
mod fleet_rig;

use std::net::SocketAddr;
use std::path::PathBuf;

use busfactory_depot::client::HttpClient;
use busfactory_depot::fleet_admin::FleetAdmin;
use busfactory_depot::roster::Standing;
use busfactory_depot_core::config::{DepotConfig, Role};
use busfactory_depot_core::ErrorCode;
use busfactory_mcp::Fleet;
use fleet_rig::{fleet, size, token};
use serde_json::json;

fn config(fleet: &fleet_rig::Fleet, address: SocketAddr, who: &str) -> DepotConfig {
    let file = fleet.dir.path().join(format!("{who}.token"));
    std::fs::write(&file, token(who)).unwrap();
    let mut config = DepotConfig::default();
    config.client.url = format!("http://{address}");
    config.client.token_file = Some(file);
    config
}

fn admin(
    fleet: &fleet_rig::Fleet,
    address: SocketAddr,
    who: &str,
    file: Option<PathBuf>,
) -> FleetAdmin {
    FleetAdmin::new(config(fleet, address, who), file)
}

async fn roster(
    fleet: &fleet_rig::Fleet,
    address: SocketAddr,
) -> Vec<busfactory_depot::roster::Member> {
    HttpClient::connect(&config(fleet, address, "op"))
        .unwrap()
        .roster()
        .await
        .unwrap()
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn an_operator_checks_a_bus_in_and_gets_the_json_the_cli_prints_799() {
    let fleet = fleet(&[("HIGARA", size(1, 1))]);
    let address = fleet.serve().await;
    let op = admin(&fleet, address, "op", None);
    let said = op
        .bus_standing("HIGARA", "in", "repaired", false)
        .await
        .unwrap();
    assert_eq!(
        said,
        json!({ "bus": "HIGARA", "standing": "in", "why": "repaired", "dropped_from_expected": false, "riding": 0 })
    );
    let members = roster(&fleet, address).await;
    let higara = members.iter().find(|m| m.hostname == "HIGARA").unwrap();
    assert_eq!(
        (higara.standing, higara.why.as_str(), higara.actor.as_str()),
        (Standing::In, "repaired", "op")
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn maintain_and_check_out_change_the_roster_and_check_out_edits_the_config_file_799() {
    let fleet = fleet(&[("HIGARA", size(1, 1)), ("MARS", size(1, 1))]);
    let address = fleet.serve().await;
    let file = fleet.dir.path().join("config.toml");
    std::fs::write(&file, "[fleet]\nexpected_buses = [\"HIGARA\", \"MARS\"]\n").unwrap();
    let op = admin(&fleet, address, "op", Some(file.clone()));
    let drained = op
        .bus_standing("HIGARA", "maintenance", "disk swap", false)
        .await
        .unwrap();
    assert_eq!(drained["standing"], "maintenance");
    assert_eq!(drained["dropped_from_expected"], false);
    let gone = op
        .bus_standing("MARS", "out", "retired", false)
        .await
        .unwrap();
    assert_eq!(gone["standing"], "out");
    assert_eq!(gone["dropped_from_expected"], true);
    let text = std::fs::read_to_string(&file).unwrap();
    assert!(!text.contains("MARS") && text.contains("HIGARA"), "{text}");
    let members = roster(&fleet, address).await;
    let standing = |name: &str| {
        members
            .iter()
            .find(|m| m.hostname == name)
            .unwrap()
            .standing
    };
    assert_eq!(standing("HIGARA"), Standing::Maintenance);
    assert_eq!(standing("MARS"), Standing::Out);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_role_and_a_leased_role_are_set_and_a_bad_lease_changes_nothing_799() {
    let fleet = fleet(&[]);
    let address = fleet.serve().await;
    let op = admin(&fleet, address, "op", None);
    let said = op
        .bus_role("HIGARA", Role::Control, "registry", None)
        .await
        .unwrap();
    assert_eq!(
        said,
        json!({ "bus": "HIGARA", "role": "control", "why": "registry" })
    );
    let leased = op
        .bus_role("MARS", Role::Control, "registry", Some("2h"))
        .await
        .unwrap();
    assert_eq!(
        leased,
        json!({ "bus": "MARS", "role": "control", "why": "registry" })
    );
    let before = roster(&fleet, address).await;
    let members = |list: &[busfactory_depot::roster::Member], name: &str| {
        list.iter().find(|m| m.hostname == name).map(|m| m.role)
    };
    assert_eq!(members(&before, "HIGARA"), Some(Some(Role::Control)));
    assert_eq!(members(&before, "MARS"), Some(Some(Role::Control)));
    let e = op
        .bus_role("HIGARA", Role::Bus, "back", Some("soon"))
        .await
        .unwrap_err();
    assert_eq!(e.code, ErrorCode::InvalidArgument);
    assert_eq!(
        members(&roster(&fleet, address).await, "HIGARA"),
        Some(Some(Role::Control))
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn without_an_operator_token_every_change_is_refused_and_the_roster_stays_799() {
    let fleet = fleet(&[("HIGARA", size(1, 1))]);
    let address = fleet.serve().await;
    let alice = admin(&fleet, address, "alice", None);
    let before = roster(&fleet, address).await;
    for e in [
        alice
            .bus_standing("HIGARA", "maintenance", "x", true)
            .await
            .unwrap_err(),
        alice
            .bus_standing("HIGARA", "in", "x", false)
            .await
            .unwrap_err(),
        alice
            .bus_standing("HIGARA", "out", "x", false)
            .await
            .unwrap_err(),
        alice
            .bus_role("HIGARA", Role::Control, "x", None)
            .await
            .unwrap_err(),
        alice
            .bus_role("HIGARA", Role::Control, "x", Some("1h"))
            .await
            .unwrap_err(),
    ] {
        assert_eq!(e.code, ErrorCode::PermissionDenied, "{e:?}");
        assert!(e.message.len() > 10, "{e:?}");
    }
    assert_eq!(roster(&fleet, address).await, before);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn an_unknown_standing_is_refused_before_the_coordinator_is_asked_799() {
    let fleet = fleet(&[("HIGARA", size(1, 1))]);
    let address = fleet.serve().await;
    let op = admin(&fleet, address, "op", None);
    let before = roster(&fleet, address).await;
    let e = op
        .bus_standing("HIGARA", "gone", "x", false)
        .await
        .unwrap_err();
    assert_eq!(e.code, ErrorCode::InvalidArgument);
    assert_eq!(roster(&fleet, address).await, before);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_guard_update_with_a_name_or_image_that_is_not_plain_runs_nothing_799() {
    let fleet = fleet(&[]);
    let address = fleet.serve().await;
    let op = admin(&fleet, address, "op", None);
    for (bus, image) in [
        ("mars; rm x", "reg/guard@sha256:aa"),
        ("mars", "reg/guard x"),
        ("mars", "$(id)"),
    ] {
        let e = op.guard_resolve(bus, Some(image), None).await.unwrap_err();
        assert_eq!(e.code, ErrorCode::InvalidArgument, "{bus} {image}: {e:?}");
    }
    let e = op
        .guard_resolve("mars", Some("reg/guard@sha256:aa"), Some(("bad image", 1)))
        .await
        .unwrap_err();
    assert_eq!(e.code, ErrorCode::InvalidArgument);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn an_approved_guard_command_is_the_one_that_runs_and_the_bus_is_not_looked_up_again_818c() {
    let fleet = fleet(&[]);
    let address = fleet.serve().await;
    let op = admin(&fleet, address, "op", None);
    let marker = fleet.dir.path().join("ran");
    let plan = busfactory_mcp::GuardPlan {
        image: "reg/guard@sha256:aa".into(),
        command: format!("echo ran > {marker:?}"),
        service: "depot-guard-mars".into(),
        found: true,
    };
    let done = op.guard_apply("b1", &plan).await.unwrap();
    assert_eq!(done["service"], "depot-guard-mars");
    assert_eq!(done["image"], "reg/guard@sha256:aa");
    assert!(marker.exists());
}
