//! A Docker Engine API that only knows what a test put in it. The JSON follows Engine 29's shapes and
//! the task error strings are the ones the #410 lab printed.

use std::sync::{Arc, Mutex};

use bytes::Bytes;
use http::{Method, Request, Response, StatusCode};
use http_body_util::{BodyExt, Full};
use hyper::body::Incoming;
use hyper::service::service_fn;
use hyper_util::rt::TokioIo;
use serde_json::{json, Value};

pub const PASSENGER_TASK: &str = "task-1";

#[derive(Default)]
pub struct Api {
    pub swarm_active: bool,
    pub buses: Vec<Value>,
    /// Service objects; the id is `id-<name>`.
    pub services: Vec<Value>,
    pub tasks: Vec<Value>,
    pub secrets: Vec<Value>,
    /// `(stream, text)`: 1 stdout, 2 stderr.
    pub logs: Vec<(u8, String)>,
    /// What the next create answers instead of 201, and whether the service is made anyway.
    pub fail_create: Option<(u16, &'static str, bool)>,
    /// A removed service's task records stay until the test takes them away.
    pub keep_tasks_on_delete: bool,
    /// `METHOD path` of everything asked, without the API version.
    pub calls: Vec<String>,
    /// Bodies of the create calls.
    pub created: Vec<Value>,
    /// Containers on this engine, as their inspect JSON reads.
    pub containers: Vec<Value>,
    /// `id?query` of every container deleted.
    pub removed_containers: Vec<String>,
    pub removed_volumes: Vec<String>,
    pub volumes: Vec<Value>,
    pub volumes_down: bool,
    pub delays: Vec<(&'static str, std::time::Duration)>,
    pub late: Vec<(&'static str, std::time::Duration)>,
}

pub type Shared = Arc<Mutex<Api>>;

pub fn bus(id: &str, cpus: u64, gib: u64) -> Value {
    json!({
        "ID": id,
        "Spec": {"Availability": "active", "Role": "worker", "Labels": {"depot.enabled": "true"}},
        "Description": {
            "Hostname": id,
            "Platform": {"Architecture": "x86_64", "OS": "linux"},
            "Resources": {"NanoCPUs": cpus * 1_000_000_000, "MemoryBytes": gib << 30},
            "Engine": {"EngineVersion": "29.10.1"}
        },
        "Status": {"State": "ready", "Addr": "10.0.0.2"}
    })
}

pub fn service(name: &str, labels: Value) -> Value {
    json!({"ID": format!("id-{name}"), "Version": {"Index": 10}, "Spec": {"Name": name, "Labels": labels}})
}

/// A task of `service`, as its record reads in `state`.
pub fn task(service: &Value, state: &str, bus: &str, err: &str) -> Value {
    let name = service["Spec"]["Name"].as_str().unwrap();
    let mut labels = service["Spec"]["Labels"].clone();
    labels["depot.service"] = json!(name);
    json!({
        "ID": PASSENGER_TASK,
        "Version": {"Index": 12},
        "ServiceID": service["ID"],
        "NodeID": bus,
        "Spec": {"ContainerSpec": {"Labels": labels},
                 "Resources": {"Reservations": {"NanoCPUs": 1_000_000_000u64, "MemoryBytes": 1u64 << 30}}},
        "Status": {"State": state, "Err": err, "ContainerStatus": {"ExitCode": 0}},
        "DesiredState": "complete"
    })
}

fn reply(status: u16, body: Value) -> Response<Full<Bytes>> {
    Response::builder()
        .status(StatusCode::from_u16(status).unwrap())
        .header("content-type", "application/json")
        .body(Full::new(Bytes::from(body.to_string())))
        .unwrap()
}

fn missing() -> Response<Full<Bytes>> {
    reply(404, json!({"message": "not found"}))
}

/// The values of one filter in the `filters` query parameter.
fn filter(query: &str, key: &str) -> Vec<String> {
    let Some(raw) = query.split('&').find_map(|p| p.strip_prefix("filters=")) else {
        return Vec::new();
    };
    let bytes = raw.replace('+', " ").into_bytes();
    let mut text = Vec::new();
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%' {
            let hex = std::str::from_utf8(&bytes[i + 1..i + 3]).unwrap();
            text.push(u8::from_str_radix(hex, 16).unwrap());
            i += 3;
        } else {
            text.push(bytes[i]);
            i += 1;
        }
    }
    let filters: Value = serde_json::from_slice(&text).unwrap();
    match &filters[key] {
        Value::Array(values) => values.iter().map(|v| v.as_str().unwrap().into()).collect(),
        _ => Vec::new(),
    }
}

fn answer(
    api: &Shared,
    method: &Method,
    path: &str,
    query: &str,
    body: &[u8],
) -> Response<Full<Bytes>> {
    let mut api = api.lock().unwrap();
    api.calls.push(format!("{method} {path}"));
    let parts: Vec<&str> = path.trim_start_matches('/').split('/').collect();
    let find = |api: &Api, key: &str| {
        api.services
            .iter()
            .position(|s| s["Spec"]["Name"] == key || s["ID"] == key)
    };
    match (method.as_str(), parts.as_slice()) {
        ("GET", ["version"]) => reply(200, json!({"Version": "29.10.1", "ApiVersion": "1.51"})),
        ("GET", ["info"]) => reply(
            200,
            json!({"ServerVersion": "29.10.1", "Swarm": {
                "LocalNodeState": if api.swarm_active { "active" } else { "inactive" },
                "ControlAvailable": api.swarm_active}}),
        ),
        ("GET", ["nodes"]) => reply(200, json!(api.buses)),
        ("GET", ["secrets"]) => reply(200, json!(api.secrets)),
        ("POST", ["secrets", "create"]) => {
            let spec: Value = serde_json::from_slice(body).unwrap();
            if api
                .secrets
                .iter()
                .any(|s| s["Spec"]["Name"] == spec["Name"])
            {
                return reply(409, json!({"message": "secret already exists"}));
            }
            let id = format!("id-{}", spec["Name"].as_str().unwrap());
            api.secrets.push(json!({"ID": id, "Spec": spec}));
            reply(201, json!({"ID": id}))
        }
        ("DELETE", ["secrets", key]) => {
            let before = api.secrets.len();
            api.secrets.retain(|s| s["ID"] != *key);
            if api.secrets.len() < before {
                reply(204, json!({}))
            } else {
                missing()
            }
        }
        ("GET", ["services"]) => {
            let want = filter(query, "label");
            let matching: Vec<&Value> = api
                .services
                .iter()
                .filter(|s| {
                    want.iter().all(|w| {
                        let (k, v) = w.split_once('=').unwrap();
                        s["Spec"]["Labels"][k] == v
                    })
                })
                .collect();
            reply(200, json!(matching))
        }
        ("GET", ["tasks"]) => {
            let want = filter(query, "service");
            let matching: Vec<&Value> = api
                .tasks
                .iter()
                .filter(|t| want.is_empty() || want.iter().any(|w| t["ServiceID"] == w.as_str()))
                .collect();
            reply(200, json!(matching))
        }
        ("POST", ["services", "create"]) => {
            let spec: Value = serde_json::from_slice(body).unwrap();
            api.created.push(spec.clone());
            let name = spec["Name"].as_str().unwrap().to_string();
            let fail = api.fail_create.take();
            let taken = find(&api, &name).is_some();
            if !taken && fail.is_none_or(|f| f.2) {
                let made =
                    json!({"ID": format!("id-{name}"), "Version": {"Index": 10}, "Spec": spec});
                api.services.push(made);
            }
            match fail {
                Some((status, message, _)) => reply(status, json!({"message": message})),
                None if taken => reply(
                    409,
                    json!({"message": "rpc error: code = AlreadyExists desc = name conflicts with an existing object"}),
                ),
                None => reply(201, json!({"ID": format!("id-{name}")})),
            }
        }
        ("GET", ["containers", "json"]) => {
            let held = filter(query, "volume");
            let listed: Vec<Value> = api
                .containers
                .iter()
                .filter(|c| {
                    held.iter().all(|volume| {
                        c["Mounts"]
                            .as_array()
                            .is_some_and(|m| m.iter().any(|m| m["Name"] == volume.as_str()))
                    })
                })
                .cloned()
                .collect();
            reply(200, json!(listed))
        }
        ("GET", ["containers", id, "json"]) => {
            match api.containers.iter().find(|c| c["Id"] == *id) {
                Some(c) => reply(200, c.clone()),
                None => missing(),
            }
        }
        ("DELETE", ["containers", id]) => {
            let before = api.containers.len();
            api.containers.retain(|c| c["Id"] != *id);
            if api.containers.len() == before {
                return missing();
            }
            api.removed_containers.push(format!("{id}?{query}"));
            reply(204, json!({}))
        }
        ("GET", ["volumes"]) if api.volumes_down => {
            reply(500, json!({"message": "engine is down"}))
        }
        ("GET", ["volumes"]) => reply(200, json!({"Volumes": api.volumes, "Warnings": null})),
        ("DELETE", ["volumes", name]) => {
            let holders: Vec<String> = api
                .containers
                .iter()
                .filter(|c| {
                    c["Mounts"]
                        .as_array()
                        .is_some_and(|m| m.iter().any(|m| m["Name"] == *name))
                })
                .filter_map(|c| c["Id"].as_str().map(str::to_string))
                .collect();
            if !holders.is_empty() {
                return reply(
                    409,
                    json!({"message": format!("remove {name}: volume is in use - [{}]", holders.join(", "))}),
                );
            }
            api.volumes.retain(|v| v["Name"] != *name);
            api.removed_volumes.push(name.to_string());
            reply(204, json!({}))
        }
        ("GET", ["services", key]) => match find(&api, key) {
            Some(i) => reply(200, api.services[i].clone()),
            None => missing(),
        },
        ("DELETE", ["services", key]) => match find(&api, key) {
            Some(i) => {
                let gone = api.services.remove(i);
                if !api.keep_tasks_on_delete {
                    api.tasks.retain(|t| t["ServiceID"] != gone["ID"]);
                }
                reply(200, json!({}))
            }
            None => missing(),
        },
        ("GET", ["services", _, "logs"]) => {
            let mut stream = Vec::new();
            for (kind, text) in &api.logs {
                stream.extend_from_slice(&[*kind, 0, 0, 0]);
                stream.extend_from_slice(&(text.len() as u32).to_be_bytes());
                stream.extend_from_slice(text.as_bytes());
            }
            Response::builder()
                .header("content-type", "application/vnd.docker.multiplexed-stream")
                .body(Full::new(Bytes::from(stream)))
                .unwrap()
        }
        _ => missing(),
    }
}

/// Serves `api` on a loopback port and returns the `tcp://` address.
pub async fn serve(api: Shared) -> String {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = format!("tcp://{}", listener.local_addr().unwrap());
    tokio::spawn(async move {
        loop {
            let (stream, _) = listener.accept().await.unwrap();
            let api = api.clone();
            tokio::spawn(async move {
                let service = service_fn(move |request: Request<Incoming>| {
                    let api = api.clone();
                    async move {
                        let method = request.method().clone();
                        let uri = request.uri().clone();
                        let path = uri.path();
                        // Drop the `/v1.51` prefix.
                        let path = path
                            .strip_prefix("/v1.")
                            .and_then(|p| p.find('/').map(|i| &p[i..]))
                            .unwrap_or(path)
                            .to_string();
                        let body = request.into_body().collect().await?.to_bytes();
                        let asked = format!("{method} {path}");
                        let wait = api
                            .lock()
                            .unwrap()
                            .delays
                            .iter()
                            .find(|(call, _)| asked.starts_with(call))
                            .map(|(_, wait)| *wait);
                        if let Some(wait) = wait {
                            tokio::time::sleep(wait).await;
                        }
                        let response =
                            answer(&api, &method, &path, uri.query().unwrap_or(""), &body);
                        let late = api
                            .lock()
                            .unwrap()
                            .late
                            .iter()
                            .find(|(call, _)| asked.starts_with(call))
                            .map(|(_, wait)| *wait);
                        if let Some(wait) = late {
                            tokio::time::sleep(wait).await;
                        }
                        Ok::<_, hyper::Error>(response)
                    }
                });
                let _ = hyper::server::conn::http1::Builder::new()
                    .serve_connection(TokioIo::new(stream), service)
                    .await;
            });
        }
    });
    address
}

#[allow(dead_code)]
pub fn set_slow(api: &mut Api, calls: Vec<(&'static str, std::time::Duration)>) {
    match std::env::var_os("DEPOT_STUB_STATE_AT_START") {
        Some(_) => {
            api.late = calls;
            api.delays.clear();
        }
        None => {
            api.delays = calls;
            api.late.clear();
        }
    }
}

#[allow(dead_code)]
pub fn clear_slow(api: &mut Api) {
    api.delays.clear();
    api.late.clear();
}
