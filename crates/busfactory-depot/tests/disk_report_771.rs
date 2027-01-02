#[path = "common/runner_rig.rs"]
mod rig;

use busfactory_depot::commands::{bus_lines, probe};
use busfactory_depot_core::{Availability, PassengerState, TicketId};
use reqwest::{Method, StatusCode};
use rig::{request, rig, Rig, GIB};

fn operator_token(rig: &Rig) -> String {
    let file = rig
        .coordinator
        .config()
        .server
        .state_dir
        .join("client.token");
    std::fs::read_to_string(file).unwrap().trim().to_owned()
}

async fn report(rig: &Rig, fields: serde_json::Value) -> StatusCode {
    let mut body =
        serde_json::json!({"cpu_pct": 3, "io_pct": 2, "memory_pct": 1, "load1_x100": 100});
    body.as_object_mut()
        .unwrap()
        .extend(fields.as_object().unwrap().clone());
    let url = format!("{}/v1/buses/w1/load", rig.url);
    rig.send(
        Method::POST,
        url,
        &operator_token(rig),
        serde_json::to_vec(&body).unwrap(),
    )
    .await
}

async fn report_disk(rig: &Rig, free: u64, total: u64) {
    let status = report(
        rig,
        serde_json::json!({"disk_free_bytes": free, "disk_total_bytes": total}),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
}

async fn buses_json(rig: &Rig) -> serde_json::Value {
    let reply = rig
        .http
        .get(format!("{}/v1/buses", rig.url))
        .bearer_auth(operator_token(rig))
        .header("depot-protocol", "3")
        .send()
        .await
        .unwrap();
    serde_json::from_slice(&reply.bytes().await.unwrap()).unwrap()
}

async fn settle(rig: &Rig) {
    rig.tick().await;
    rig.tick().await;
}

fn submit(rig: &Rig, key: &str) -> TicketId {
    rig.coordinator
        .submit(&rig::operator(), &request(key, &[]))
        .unwrap()
        .ticket_id
}

#[tokio::test]
async fn a_load_report_with_disk_figures_shows_them_on_the_bus_771() {
    let rig = rig().await;
    report_disk(&rig, 50 * GIB, 100 * GIB).await;
    settle(&rig).await;
    let disk = buses_json(&rig).await["buses"][0]["disk"].clone();
    assert_eq!(disk["free"], 50 * GIB, "{disk}");
    assert_eq!(disk["total"], 100 * GIB, "{disk}");
}

#[tokio::test]
async fn a_report_below_the_floor_holds_the_bus_and_says_why_771() {
    let rig = rig().await;
    report_disk(&rig, GIB, 100 * GIB).await;
    let passenger = submit(&rig, "held-771");
    settle(&rig).await;
    assert_eq!(rig.state(passenger), PassengerState::Queued);
    assert_eq!(rig.backend.creates(), 0);
    let bus = rig.coordinator.buses().await.buses[0].clone();
    assert_eq!(bus.availability, Availability::Draining);
    let why = bus.availability_reason.unwrap_or_default();
    assert!(why.contains("floor"), "{why}");

    rig.clock.advance(5_000);
    report_disk(&rig, 50 * GIB, 100 * GIB).await;
    settle(&rig).await;
    assert_eq!(rig.state(passenger), PassengerState::Running);
}

#[tokio::test]
async fn disk_figures_that_went_stale_no_longer_hold_the_bus_and_it_says_so_771() {
    let rig = rig().await;
    report_disk(&rig, GIB, 100 * GIB).await;
    settle(&rig).await;
    assert_eq!(
        rig.coordinator.buses().await.buses[0].availability,
        Availability::Draining
    );

    rig.clock.advance(61_000);
    settle(&rig).await;
    let bus = rig.coordinator.buses().await.buses[0].clone();
    assert_eq!(bus.availability, Availability::Ready);
    assert_eq!(bus.disk.and_then(|disk| disk.free), None);
    let shown = serde_json::to_string(&bus).unwrap();
    assert!(shown.contains("disk not reported"), "{shown}");
}

#[tokio::test]
async fn a_bus_that_never_reported_says_disk_not_reported_771() {
    let rig = rig().await;
    settle(&rig).await;
    let shown = buses_json(&rig).await["buses"][0].to_string();
    assert!(shown.contains("disk not reported"), "{shown}");
    let table = bus_lines(&rig.coordinator.buses().await).join("\n");
    assert!(table.contains("disk not reported"), "{table}");
}

#[tokio::test]
async fn a_report_without_disk_figures_says_disk_not_reported_771() {
    let rig = rig().await;
    assert_eq!(report(&rig, serde_json::json!({})).await, StatusCode::OK);
    settle(&rig).await;
    let shown = buses_json(&rig).await["buses"][0].to_string();
    assert!(shown.contains("disk not reported"), "{shown}");
}

#[tokio::test]
async fn a_small_disk_with_room_to_spare_is_not_drained_by_the_default_floor_771() {
    let rig = rig().await;
    rig.backend.set_disk("w1", 12 * GIB, 16 * GIB);
    let passenger = submit(&rig, "small-771");
    settle(&rig).await;
    let bus = rig.coordinator.buses().await.buses[0].clone();
    assert_eq!(
        bus.availability,
        Availability::Ready,
        "{:?}",
        bus.availability_reason
    );
    assert_eq!(rig.state(passenger), PassengerState::Running);
}

#[tokio::test]
async fn a_small_disk_that_is_nearly_full_is_still_held_771() {
    let rig = rig().await;
    rig.backend.set_disk("w1", GIB, 16 * GIB);
    let passenger = submit(&rig, "full-771");
    settle(&rig).await;
    assert_eq!(
        rig.coordinator.buses().await.buses[0].availability,
        Availability::Draining
    );
    assert_eq!(rig.state(passenger), PassengerState::Queued);
}

#[tokio::test]
async fn the_queue_says_it_waits_for_disk_on_a_bus_held_by_the_floor_771() {
    let rig = rig().await;
    report_disk(&rig, GIB, 100 * GIB).await;
    let passenger = submit(&rig, "queued-771");
    settle(&rig).await;
    let reason = rig
        .coordinator
        .status(&rig::operator(), passenger)
        .unwrap()
        .reason
        .unwrap_or_default();
    assert!(reason.contains("waits for disk on w1"), "{reason}");
    assert!(reason.contains("floor"), "{reason}");
}

#[tokio::test]
async fn space_held_by_saved_build_caches_is_named_in_the_figure_and_the_reason_771() {
    let rig = rig::rig_with(|config, _| {
        config
            .fleet
            .bus_engines
            .insert("w1".into(), "tcp://127.0.0.1:1".into());
    })
    .await;
    let mut request = request("cached-771", &[]);
    request.cache_key = Some("tree-771".into());
    rig.coordinator.submit(&rig::operator(), &request).unwrap();
    settle(&rig).await;
    let journal =
        rusqlite::Connection::open(rig.dir.path().join("state").join("journal.sqlite")).unwrap();
    let marked = journal
        .execute("UPDATE cache_key_buses SET bytes = ?1", [6 * GIB as i64])
        .unwrap();
    assert_eq!(marked, 1);
    report_disk(&rig, GIB, 100 * GIB).await;
    settle(&rig).await;
    let bus = buses_json(&rig).await["buses"][0].clone();
    assert_eq!(bus["disk_cache_bytes"], 6 * GIB, "{bus}");
    let why = bus["availability_reason"].as_str().unwrap_or_default();
    assert!(
        why.contains("6GiB") && why.contains("saved build caches"),
        "{why}"
    );
}

#[tokio::test]
async fn a_probe_reports_the_free_and_total_bytes_of_its_disk_771() {
    let rig = rig().await;
    let proc = tempfile::tempdir().unwrap();
    std::fs::create_dir(proc.path().join("pressure")).unwrap();
    let calm = "some avg10=0.00 avg60=0.00 avg300=0.00 total=0\n";
    for name in ["io", "cpu", "memory"] {
        std::fs::write(proc.path().join("pressure").join(name), calm).unwrap();
    }
    std::fs::write(proc.path().join("loadavg"), "0.10 0.10 0.10 1/100 9\n").unwrap();
    assert_eq!(
        probe(&rig.client(), "w1", proc.path(), 10, true, None)
            .await
            .unwrap(),
        0
    );
    settle(&rig).await;
    let disk = buses_json(&rig).await["buses"][0]["disk"].clone();
    let (free, total) = (
        disk["free"].as_u64().unwrap(),
        disk["total"].as_u64().unwrap(),
    );
    assert!(total > 0 && free <= total, "{disk}");
}

async fn report_host(rig: &Rig, free: u64, total: u64) {
    let status = report(
        rig,
        serde_json::json!({
            "disk_free_bytes": 50 * GIB,
            "disk_total_bytes": 100 * GIB,
            "host_disk_free_bytes": free,
            "host_disk_total_bytes": total,
        }),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
}

#[tokio::test]
async fn a_host_volume_below_the_floor_holds_the_bus_and_says_so_943() {
    let rig = rig().await;
    report_host(&rig, GIB, 926 * GIB).await;
    let passenger = submit(&rig, "host-held-943");
    settle(&rig).await;
    assert_eq!(rig.state(passenger), PassengerState::Queued);
    assert_eq!(rig.backend.creates(), 0);
    let bus = rig.coordinator.buses().await.buses[0].clone();
    assert_eq!(bus.availability, Availability::Draining);
    let why = bus.availability_reason.unwrap_or_default();
    assert!(
        why.contains("host volume") && why.contains("floor"),
        "{why}"
    );

    rig.clock.advance(5_000);
    report_host(&rig, 400 * GIB, 926 * GIB).await;
    settle(&rig).await;
    assert_eq!(rig.state(passenger), PassengerState::Running);
}

#[tokio::test]
async fn host_volume_figures_show_on_the_bus_and_in_the_table_943() {
    let rig = rig().await;
    report_host(&rig, 400 * GIB, 926 * GIB).await;
    settle(&rig).await;
    let disk = buses_json(&rig).await["buses"][0]["disk"].clone();
    assert_eq!(disk["host_free"], 400 * GIB, "{disk}");
    assert_eq!(disk["host_total"], 926 * GIB, "{disk}");
    let table = bus_lines(&rig.coordinator.buses().await).join("\n");
    assert!(table.contains("host volume"), "{table}");
}

#[tokio::test]
async fn host_volume_figures_that_went_stale_no_longer_hold_the_bus_943() {
    let rig = rig().await;
    report_host(&rig, GIB, 926 * GIB).await;
    settle(&rig).await;
    assert_eq!(
        rig.coordinator.buses().await.buses[0].availability,
        Availability::Draining
    );
    rig.clock.advance(61_000);
    report_disk(&rig, 50 * GIB, 100 * GIB).await;
    settle(&rig).await;
    let bus = rig.coordinator.buses().await.buses[0].clone();
    assert_eq!(bus.availability, Availability::Ready);
}

#[tokio::test]
async fn a_draining_bus_is_not_eligible_in_the_table_943() {
    let rig = rig().await;
    report_disk(&rig, GIB, 100 * GIB).await;
    settle(&rig).await;
    let table = bus_lines(&rig.coordinator.buses().await);
    let row: Vec<&str> = table[1].split_whitespace().collect();
    let state = row.iter().position(|word| *word == "draining").unwrap();
    assert_eq!(row[state + 1], "no", "{}", table[1]);
}

#[tokio::test]
async fn a_probe_with_a_host_volume_mount_reports_its_figures_943() {
    let rig = rig().await;
    let root = tempfile::tempdir().unwrap();
    let proc = root.path().join("proc");
    std::fs::create_dir_all(proc.join("pressure")).unwrap();
    std::fs::create_dir(root.path().join("host-volume")).unwrap();
    let calm = "some avg10=0.00 avg60=0.00 avg300=0.00 total=0\n";
    for name in ["io", "cpu", "memory"] {
        std::fs::write(proc.join("pressure").join(name), calm).unwrap();
    }
    std::fs::write(proc.join("loadavg"), "0.10 0.10 0.10 1/100 9\n").unwrap();
    assert_eq!(
        probe(&rig.client(), "w1", &proc, 10, true, None)
            .await
            .unwrap(),
        0
    );
    settle(&rig).await;
    let disk = buses_json(&rig).await["buses"][0]["disk"].clone();
    let (free, total) = (
        disk["host_free"].as_u64().unwrap_or(0),
        disk["host_total"].as_u64().unwrap_or(0),
    );
    assert!(total > 0 && free <= total, "{disk}");
}

#[tokio::test]
async fn a_probe_without_a_host_volume_mount_reports_no_host_figures_943() {
    let rig = rig().await;
    let root = tempfile::tempdir().unwrap();
    let proc = root.path().join("proc");
    std::fs::create_dir_all(proc.join("pressure")).unwrap();
    let calm = "some avg10=0.00 avg60=0.00 avg300=0.00 total=0\n";
    for name in ["io", "cpu", "memory"] {
        std::fs::write(proc.join("pressure").join(name), calm).unwrap();
    }
    std::fs::write(proc.join("loadavg"), "0.10 0.10 0.10 1/100 9\n").unwrap();
    probe(&rig.client(), "w1", &proc, 10, true, None)
        .await
        .unwrap();
    settle(&rig).await;
    let disk = buses_json(&rig).await["buses"][0]["disk"].clone();
    assert!(disk["host_total"].is_null(), "{disk}");
    assert!(disk["total"].as_u64().unwrap() > 0, "{disk}");
}

#[tokio::test]
async fn a_cache_suffix_on_the_floor_reason_reads_in_gib_1043() {
    let rig = rig::rig_with(|config, _| {
        config
            .fleet
            .bus_engines
            .insert("w1".into(), "tcp://127.0.0.1:1".into());
    })
    .await;
    let mut request = request("cached-1043", &[]);
    request.cache_key = Some("tree-1043".into());
    rig.coordinator.submit(&rig::operator(), &request).unwrap();
    settle(&rig).await;
    let journal =
        rusqlite::Connection::open(rig.dir.path().join("state").join("journal.sqlite")).unwrap();
    journal
        .execute(
            "UPDATE cache_key_buses SET bytes = ?1",
            [(6 * GIB + GIB / 2) as i64],
        )
        .unwrap();
    report_disk(&rig, GIB, 100 * GIB).await;
    settle(&rig).await;
    let bus = buses_json(&rig).await["buses"][0].clone();
    let why = bus["availability_reason"].as_str().unwrap_or_default();
    assert!(
        why.ends_with(", 6.5GiB of it held by saved build caches"),
        "{why}"
    );
}

#[tokio::test]
async fn the_disk_cell_of_the_buses_table_reads_in_gib_1043() {
    let rig = rig().await;
    report_disk(&rig, GIB * 75 / 10, 100 * GIB).await;
    settle(&rig).await;
    let table = bus_lines(&rig.coordinator.buses().await).join("\n");
    assert!(table.contains("7.5GiB free"), "{table}");
    assert!(!table.contains("7680MiB"), "{table}");
}
