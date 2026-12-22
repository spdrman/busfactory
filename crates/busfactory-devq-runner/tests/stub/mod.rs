//! A stand-in for the coordinator's runner endpoints (#416): one request per connection, over plain
//! TCP or TLS, with a bearer token per attempt. Shared with the lab test in `busfactory-devq`.
#![allow(dead_code)]

use std::collections::HashMap;
use std::io::{BufRead, BufReader, Read, Write};
use std::net::{SocketAddr, TcpListener, ToSocketAddrs};
use std::sync::{Arc, Mutex};

use busfactory_devq_core::report::{FinalReport, LogChunk, RunnerManifest, RUNNER_API};
use busfactory_devq_core::snapshot::SnapshotManifest;
use rustls::pki_types::{PrivateKeyDer, PrivatePkcs8KeyDer};

#[derive(Default)]
pub struct Attempt {
    pub token: String,
    pub manifest: Option<RunnerManifest>,
    pub snapshot: Option<(SnapshotManifest, Vec<u8>)>,
    pub extras: std::collections::BTreeMap<String, (SnapshotManifest, Vec<u8>)>,
    pub logs: Vec<LogChunk>,
    pub reports: Vec<FinalReport>,
    /// Answer the report with a 500, as a coordinator that cannot store it.
    pub refuse_report: bool,
    /// Answer this many artifact uploads with a 429 first.
    pub busy_uploads: u32,
    /// Digests of the artifact uploads that were taken.
    pub uploaded: Vec<String>,
    pub down: bool,
    pub ack: bool,
    pub forget_posts: u32,
}

impl Attempt {
    pub fn output(&self) -> String {
        self.logs.iter().map(|c| c.data.as_str()).collect()
    }
}

pub type Attempts = Arc<Mutex<HashMap<String, Attempt>>>;

pub struct Stub {
    pub address: SocketAddr,
    pub attempts: Attempts,
    /// The CA to hand to the runner, when serving TLS.
    pub ca_pem: Option<String>,
}

/// Serves until the test process ends. `tls_name` is the name or address in the certificate.
pub fn serve(listen: impl ToSocketAddrs, tls_name: Option<&str>) -> Stub {
    let listener = TcpListener::bind(listen).unwrap();
    let address = listener.local_addr().unwrap();
    let attempts = Attempts::default();
    let tls = tls_name.map(certificate);
    let ca_pem = tls.as_ref().map(|(ca, _)| ca.clone());
    let config = tls.map(|(_, config)| config);
    let shared = attempts.clone();
    std::thread::spawn(move || {
        for stream in listener.incoming().flatten() {
            let attempts = shared.clone();
            let config = config.clone();
            std::thread::spawn(move || match config {
                Some(config) => {
                    let Ok(connection) = rustls::ServerConnection::new(config) else {
                        return;
                    };
                    let mut tls = rustls::StreamOwned::new(connection, stream);
                    answer(&mut tls, &attempts);
                    tls.conn.send_close_notify();
                    let _ = tls.flush();
                }
                None => {
                    let mut stream = stream;
                    answer(&mut stream, &attempts);
                }
            });
        }
    });
    Stub {
        address,
        attempts,
        ca_pem,
    }
}

/// A throwaway CA and a server certificate signed by it.
fn certificate(name: &str) -> (String, Arc<rustls::ServerConfig>) {
    let ca_key = rcgen::KeyPair::generate().unwrap();
    let mut ca = rcgen::CertificateParams::new(Vec::new()).unwrap();
    ca.is_ca = rcgen::IsCa::Ca(rcgen::BasicConstraints::Unconstrained);
    let ca = ca.self_signed(&ca_key).unwrap();
    let key = rcgen::KeyPair::generate().unwrap();
    let leaf = rcgen::CertificateParams::new(vec![name.to_string()])
        .unwrap()
        .signed_by(&key, &ca, &ca_key)
        .unwrap();
    let config = rustls::ServerConfig::builder_with_provider(Arc::new(
        rustls::crypto::ring::default_provider(),
    ))
    .with_safe_default_protocol_versions()
    .unwrap()
    .with_no_client_auth()
    .with_single_cert(
        vec![leaf.der().clone()],
        PrivateKeyDer::Pkcs8(PrivatePkcs8KeyDer::from(key.serialize_der())),
    )
    .unwrap();
    (ca.pem(), Arc::new(config))
}

fn answer(stream: &mut (impl Read + Write), attempts: &Attempts) {
    let mut reader = BufReader::new(&mut *stream);
    let mut line = String::new();
    if reader.read_line(&mut line).is_err() {
        return;
    }
    let mut words = line.split_whitespace();
    let (Some(method), Some(path)) = (words.next(), words.next()) else {
        return;
    };
    let (method, path) = (method.to_string(), path.to_string());
    let (mut length, mut token) = (0usize, String::new());
    loop {
        let mut header = String::new();
        if reader.read_line(&mut header).is_err() || header.trim().is_empty() {
            break;
        }
        if let Some((name, value)) = header.split_once(':') {
            match name.to_ascii_lowercase().as_str() {
                "content-length" => length = value.trim().parse().unwrap_or(0),
                "authorization" => token = value.trim().trim_start_matches("Bearer ").to_string(),
                _ => {}
            }
        }
    }
    let mut body = vec![0; length];
    if reader.read_exact(&mut body).is_err() {
        return;
    }
    let (status, reply) = route(&method, &path, &token, &body, attempts);
    let head = format!(
        "HTTP/1.1 {status} -\r\ncontent-length: {}\r\nconnection: close\r\n\r\n",
        reply.len()
    );
    let _ = stream.write_all(head.as_bytes());
    let _ = stream.write_all(&reply);
    let _ = stream.flush();
}

fn route(
    method: &str,
    path: &str,
    token: &str,
    body: &[u8],
    attempts: &Attempts,
) -> (u16, Vec<u8>) {
    let Some((id, tail)) = path
        .strip_prefix(RUNNER_API)
        .and_then(|p| p.trim_start_matches('/').split_once('/'))
    else {
        return (404, Vec::new());
    };
    let mut attempts = attempts.lock().unwrap();
    let Some(attempt) = attempts.get_mut(id) else {
        return (404, Vec::new());
    };
    if token != attempt.token {
        return (401, Vec::new());
    }
    if attempt.down {
        return (503, Vec::new());
    }
    let found = |bytes: Option<Vec<u8>>| bytes.map_or((404, Vec::new()), |b| (200, b));
    match (method, tail) {
        ("GET", "manifest") => found(
            attempt
                .manifest
                .as_ref()
                .map(|m| serde_json::to_vec(m).unwrap()),
        ),
        ("GET", extra) if extra.starts_with("snapshot/extra/") => {
            let rest = &extra["snapshot/extra/".len()..];
            match rest.split_once('/') {
                Some((name, "manifest")) => found(
                    attempt
                        .extras
                        .get(name)
                        .map(|(m, _)| serde_json::to_vec(m).unwrap()),
                ),
                Some((name, "archive")) => {
                    found(attempt.extras.get(name).map(|(_, a)| a.clone()))
                }
                _ => (404, Vec::new()),
            }
        }
        ("GET", "snapshot/manifest") => found(
            attempt
                .snapshot
                .as_ref()
                .map(|(m, _)| serde_json::to_vec(m).unwrap()),
        ),
        ("GET", "snapshot/archive") => found(attempt.snapshot.as_ref().map(|(_, a)| a.clone())),
        ("POST", "logs") if attempt.ack => {
            let chunks: Vec<LogChunk> = serde_json::from_slice(body).unwrap();
            if attempt.forget_posts > 0 {
                attempt.forget_posts -= 1;
            } else {
                for chunk in chunks {
                    if chunk.seq == attempt.logs.len() as u64 + 1 {
                        attempt.logs.push(chunk);
                    }
                }
            }
            let reply = serde_json::json!({ "stored_seq": attempt.logs.len() });
            (200, serde_json::to_vec(&reply).unwrap())
        }
        ("POST", "logs") => {
            let chunks: Vec<LogChunk> = serde_json::from_slice(body).unwrap();
            attempt.logs.extend(chunks);
            (200, Vec::new())
        }
        ("POST", "report") if attempt.refuse_report => (500, Vec::new()),
        ("POST", "report") => {
            attempt.reports.push(serde_json::from_slice(body).unwrap());
            (200, Vec::new())
        }
        ("PUT", _) if tail.starts_with("artifacts/") && attempt.busy_uploads > 0 => {
            attempt.busy_uploads -= 1;
            (429, Vec::new())
        }
        ("PUT", _) if tail.starts_with("artifacts/") => {
            attempt
                .uploaded
                .push(tail["artifacts/".len()..].to_string());
            (200, Vec::new())
        }
        _ => (404, Vec::new()),
    }
}
