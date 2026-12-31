#[path = "common/docker_api.rs"]
mod docker_api;
#[path = "common/runner_rig.rs"]
#[allow(dead_code)]
mod rig;

use std::sync::{Arc, Mutex};

use busfactory_depot::cleanup::{Janitor, Policy};
use busfactory_depot::cleanup_docker::connect;
use busfactory_depot::doctor::examine;
use busfactory_depot::swarm::SwarmDriver;
use busfactory_depot_core::config::DepotConfig;
use busfactory_depot_core::driver::Driver;
use busfactory_depot_core::TripId;
use bytes::Bytes;
use docker_api::{bus, service, task, Api, Shared};
use http::{Request, Response, StatusCode};
use http_body_util::{BodyExt, Full};
use hyper::body::Incoming;
use hyper::service::service_fn;
use hyper_util::rt::TokioIo;
use serde_json::{json, Value};

thread_local! {
    static CAPTURED: std::cell::RefCell<Vec<u8>> = const { std::cell::RefCell::new(Vec::new()) };
}

struct Captured;

impl std::io::Write for Captured {
    fn write(&mut self, bytes: &[u8]) -> std::io::Result<usize> {
        CAPTURED.with(|log| log.borrow_mut().extend_from_slice(bytes));
        Ok(bytes.len())
    }

    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

fn capture_log() {
    static INSTALLED: std::sync::Once = std::sync::Once::new();
    INSTALLED.call_once(|| {
        tracing_subscriber::fmt()
            .with_ansi(false)
            .with_max_level(tracing::Level::DEBUG)
            .with_writer(|| Captured)
            .init();
    });
    CAPTURED.with(|log| log.borrow_mut().clear());
}

fn logged(text: &str) -> Vec<String> {
    CAPTURED.with(|log| {
        String::from_utf8_lossy(&log.borrow())
            .lines()
            .filter(|line| line.contains(text))
            .map(str::to_owned)
            .collect()
    })
}

type Answers = Vec<(String, Vec<(u16, Value)>)>;

struct Scripted {
    answers: Answers,
    asked: Vec<String>,
}

async fn scripted_engine(answers: Answers) -> (Arc<Mutex<Scripted>>, String) {
    let script = Arc::new(Mutex::new(Scripted {
        answers,
        asked: Vec::new(),
    }));
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = format!("tcp://{}", listener.local_addr().unwrap());
    let serving = script.clone();
    tokio::spawn(async move {
        loop {
            let (stream, _) = listener.accept().await.unwrap();
            let script = serving.clone();
            tokio::spawn(async move {
                let service = service_fn(move |request: Request<Incoming>| {
                    let script = script.clone();
                    async move {
                        let path = request.uri().path().to_string();
                        let path = path
                            .strip_prefix("/v1.")
                            .and_then(|p| p.find('/').map(|i| &p[i..]))
                            .unwrap_or(&path)
                            .to_string();
                        let asked = format!("{} {path}", request.method());
                        request.into_body().collect().await?;
                        let mut script = script.lock().unwrap();
                        script.asked.push(asked.clone());
                        let (status, body) = script
                            .answers
                            .iter_mut()
                            .find(|(prefix, _)| asked.starts_with(prefix))
                            .map(|(_, queue)| {
                                if queue.len() > 1 {
                                    queue.remove(0)
                                } else {
                                    queue[0].clone()
                                }
                            })
                            .unwrap_or((404, json!({"message": "not found"})));
                        Ok::<_, hyper::Error>(
                            Response::builder()
                                .status(StatusCode::from_u16(status).unwrap())
                                .header("content-type", "application/json")
                                .body(Full::new(Bytes::from(body.to_string())))
                                .unwrap(),
                        )
                    }
                });
                let _ = hyper::server::conn::http1::Builder::new()
                    .serve_connection(TokioIo::new(stream), service)
                    .await;
            });
        }
    });
    (script, address)
}

fn name_of(n: u32) -> String {
    format!("depot-local-passenger-{n}")
}

fn passenger(n: u32, bus: &str, trip: TripId) -> (Value, Value) {
    let live = service(
        &name_of(n),
        json!({"depot.managed": "true", "depot.fleet": "local", "depot.trip": trip.to_string()}),
    );
    let mut finished = task(&live, "complete", bus, "");
    finished["ID"] = json!(format!("task-{n}"));
    finished["DesiredState"] = json!("shutdown");
    (live, finished)
}

async fn manager_with(passengers: Vec<(Value, Value)>, buses: &[&str]) -> String {
    let (services, tasks) = passengers.into_iter().unzip();
    let manager: Shared = Arc::new(Mutex::new(Api {
        swarm_active: true,
        buses: buses.iter().map(|b| bus(b, 4, 8)).collect(),
        services,
        tasks,
        ..Api::default()
    }));
    docker_api::serve(manager).await
}

fn volume_of(trip: TripId) -> String {
    format!("depot-work-{trip}")
}

fn delete_volume(trip: TripId) -> String {
    format!("DELETE /volumes/{}", volume_of(trip))
}

fn in_use(trip: TripId) -> (u16, Value) {
    (
        409,
        json!({"message": format!("remove {}: volume is in use - [c1]", volume_of(trip))}),
    )
}

fn holder(trip: TripId) -> Value {
    json!({
        "Id": "c1",
        "Config": {"Labels": {"depot.managed": "true", "depot.fleet": "local", "depot.trip": trip.to_string()}},
    })
}

fn gone_container() -> (u16, Value) {
    (404, json!({"message": "No such container: c1"}))
}

fn removed(asked: &Arc<Mutex<Scripted>>) -> usize {
    asked
        .lock()
        .unwrap()
        .asked
        .iter()
        .filter(|a| a.starts_with("DELETE /volumes/"))
        .count()
}

#[tokio::test]
async fn a_bus_with_no_engine_address_is_warned_about_once_however_many_passengers_leave_956() {
    capture_log();
    let trips: Vec<TripId> = (0..3).map(|_| TripId::new()).collect();
    let address = manager_with(
        vec![
            passenger(1, "n1", trips[0]),
            passenger(2, "n1", trips[1]),
            passenger(3, "n2", trips[2]),
        ],
        &["n1", "n2"],
    )
    .await;
    let swarm = SwarmDriver::new(Some(address), "local", "depot.enabled=true");
    for n in 1..=3 {
        swarm.stop(&name_of(n)).await.unwrap();
    }
    let warned: Vec<String> = logged("fleet.bus_engines has no address")
        .into_iter()
        .filter(|l| l.contains("WARN"))
        .collect();
    assert_eq!(warned.len(), 2, "{warned:?}");
    assert!(warned.iter().all(|l| l.contains("WARN")), "{warned:?}");
    assert!(warned.iter().any(|l| l.contains("bus=n1")), "{warned:?}");
    assert!(warned.iter().any(|l| l.contains("bus=n2")), "{warned:?}");
}

#[tokio::test]
async fn a_holder_that_is_already_gone_when_inspected_still_lets_the_volume_go_956() {
    capture_log();
    let trip = TripId::new();
    let address = manager_with(vec![passenger(1, "n1", trip)], &["n1"]).await;
    let (engine, engine_address) = scripted_engine(vec![
        (delete_volume(trip), vec![in_use(trip), (204, json!({}))]),
        (
            "GET /containers/json".into(),
            vec![(200, json!([{"Id": "c1"}]))],
        ),
        ("GET /containers/c1/json".into(), vec![gone_container()]),
    ])
    .await;
    let swarm = SwarmDriver::new(Some(address), "local", "depot.enabled=true")
        .with_bus_engines([("n1".to_string(), engine_address)]);
    let answer = swarm.stop(&name_of(1)).await;
    assert!(answer.is_ok(), "{answer:?}");
    assert_eq!(removed(&engine), 2);
    assert!(logged("WARN").is_empty(), "{:?}", logged("WARN"));
}

#[tokio::test]
async fn a_removal_already_in_progress_on_the_retry_counts_as_removed_956() {
    capture_log();
    let trip = TripId::new();
    let address = manager_with(vec![passenger(1, "n1", trip)], &["n1"]).await;
    let (engine, engine_address) = scripted_engine(vec![
        (
            delete_volume(trip),
            vec![
                in_use(trip),
                (
                    409,
                    json!({"message": format!("removal of volume {} is already in progress", volume_of(trip))}),
                ),
            ],
        ),
        ("GET /containers/json".into(), vec![(200, json!([]))]),
    ])
    .await;
    let swarm = SwarmDriver::new(Some(address), "local", "depot.enabled=true")
        .with_bus_engines([("n1".to_string(), engine_address)]);
    let answer = swarm.stop(&name_of(1)).await;
    assert!(answer.is_ok(), "{answer:?}");
    assert_eq!(removed(&engine), 2);
    assert!(logged("WARN").is_empty(), "{:?}", logged("WARN"));
}

#[tokio::test]
async fn a_holder_removal_already_in_progress_counts_as_removed_956() {
    capture_log();
    let trip = TripId::new();
    let address = manager_with(vec![passenger(1, "n1", trip)], &["n1"]).await;
    let (engine, engine_address) = scripted_engine(vec![
        (delete_volume(trip), vec![in_use(trip), (204, json!({}))]),
        (
            "GET /containers/json".into(),
            vec![(200, json!([{"Id": "c1"}]))],
        ),
        ("GET /containers/c1/json".into(), vec![(200, holder(trip))]),
        (
            "DELETE /containers/c1".into(),
            vec![(
                409,
                json!({"message": "removal of container c1 is already in progress"}),
            )],
        ),
    ])
    .await;
    let swarm = SwarmDriver::new(Some(address), "local", "depot.enabled=true")
        .with_bus_engines([("n1".to_string(), engine_address)]);
    let answer = swarm.stop(&name_of(1)).await;
    assert!(answer.is_ok(), "{answer:?}");
    assert_eq!(removed(&engine), 2);
}

#[tokio::test]
async fn a_volume_still_in_use_on_the_retry_is_still_an_error_956() {
    let trip = TripId::new();
    let address = manager_with(vec![passenger(1, "n1", trip)], &["n1"]).await;
    let (_engine, engine_address) = scripted_engine(vec![
        (delete_volume(trip), vec![in_use(trip)]),
        ("GET /containers/json".into(), vec![(200, json!([]))]),
    ])
    .await;
    let swarm = SwarmDriver::new(Some(address), "local", "depot.enabled=true")
        .with_bus_engines([("n1".to_string(), engine_address)]);
    assert!(swarm.stop(&name_of(1)).await.is_err());
}

async fn work_volume_rows(rig: &rig::Rig) -> Vec<Value> {
    let mut client = DepotConfig::default();
    client.client.url = rig.url.clone();
    client.client.token_file = Some(rig.dir.path().join("state").join("client.token"));
    let report = serde_json::to_value(examine(&client).await).unwrap();
    report["checks"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|c| c["detail"].as_str().unwrap().contains("work volumes stay"))
        .cloned()
        .collect()
}

#[tokio::test]
async fn doctor_names_a_bus_whose_work_volumes_stay_because_it_has_no_engine_address_956() {
    let rig = rig::rig().await;
    let rows = work_volume_rows(&rig).await;
    assert_eq!(rows.len(), 1, "{rows:?}");
    assert_eq!(rows[0]["verdict"], "warn");
    assert!(
        rows[0]["detail"].as_str().unwrap().contains("w1"),
        "{rows:?}"
    );
    assert!(
        !rows[0]["detail"].as_str().unwrap().contains("docker_hosts"),
        "{rows:?}"
    );
    assert!(
        rows[0]["fix"].as_str().unwrap().contains("bus_engines"),
        "{rows:?}"
    );
}

#[tokio::test]
async fn doctor_lists_no_row_for_an_engine_address_or_a_docker_host_which_is_a_known_gap_956() {
    let with_engine = rig::rig_with(|config, _| {
        config
            .fleet
            .bus_engines
            .insert("w1".into(), "tcp://127.0.0.1:1".into());
    })
    .await;
    let rows = work_volume_rows(&with_engine).await;
    assert!(rows.is_empty(), "{rows:?}");
    let with_host = rig::rig().await;
    with_host.coordinator.set_janitor(Janitor {
        buses: connect(
            &std::collections::BTreeMap::from([(
                "w1".to_string(),
                "tcp://127.0.0.1:1".to_string(),
            )]),
            "local",
        )
        .unwrap(),
        policy: Policy {
            approved: Vec::new(),
            keep_last: 0,
            fleet_repos: Vec::new(),
        },
    });
    let rows = work_volume_rows(&with_host).await;
    assert!(rows.is_empty(), "{rows:?}");
}
