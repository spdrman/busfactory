use std::io::{Read, Write};
use std::net::{TcpListener, TcpStream};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use busfactory_otel::{Destination, Exporter};
use serde_json::json;

fn dest(port: u16, timeout_ms: u64) -> Destination {
    Destination {
        endpoint: format!("http://127.0.0.1:{port}/v1/traces"),
        headers: vec![("authorization".into(), "Bearer planted-secret-77".into())],
        timeout: Duration::from_millis(timeout_ms),
    }
}

fn closed_port() -> u16 {
    TcpListener::bind("127.0.0.1:0")
        .unwrap()
        .local_addr()
        .unwrap()
        .port()
}

fn read_request(s: &mut TcpStream) -> String {
    s.set_read_timeout(Some(Duration::from_secs(5))).unwrap();
    let mut got = Vec::new();
    let mut buf = [0u8; 4096];
    loop {
        let n = s.read(&mut buf).unwrap_or(0);
        if n == 0 {
            break;
        }
        got.extend_from_slice(&buf[..n]);
        let text = String::from_utf8_lossy(&got).into_owned();
        if let Some((head, body)) = text.split_once("\r\n\r\n") {
            let want = head
                .lines()
                .find_map(|l| {
                    l.to_ascii_lowercase()
                        .strip_prefix("content-length:")
                        .map(|v| v.trim().parse::<usize>().unwrap())
                })
                .unwrap_or(0);
            if body.len() >= want {
                break;
            }
        }
    }
    String::from_utf8_lossy(&got).into_owned()
}

fn receiver(status: &'static str) -> (u16, Arc<Mutex<Vec<String>>>) {
    let l = TcpListener::bind("127.0.0.1:0").unwrap();
    let port = l.local_addr().unwrap().port();
    let seen = Arc::new(Mutex::new(Vec::new()));
    let keep = seen.clone();
    std::thread::spawn(move || {
        for s in l.incoming() {
            let Ok(mut s) = s else { return };
            let request = read_request(&mut s);
            keep.lock().unwrap().push(request);
            let _ = s.write_all(
                format!("HTTP/1.1 {status}\r\ncontent-length: 2\r\nconnection: close\r\n\r\n{{}}")
                    .as_bytes(),
            );
        }
    });
    (port, seen)
}

fn said() -> (
    Arc<Mutex<Vec<String>>>,
    impl Fn(&str) + Send + Sync + 'static,
) {
    let lines = Arc::new(Mutex::new(Vec::new()));
    let keep = lines.clone();
    (lines, move |l: &str| {
        keep.lock().unwrap().push(l.to_owned())
    })
}

#[test]
fn what_is_sent_reaches_the_receiver_with_its_headers_and_flush_waits_for_it() {
    let (port, seen) = receiver("200 OK");
    let (lines, say) = said();
    let exporter = Exporter::start(dest(port, 2000), 8, say);
    assert!(exporter.send(json!({ "resourceSpans": [], "n": 1 })));
    assert!(exporter.send(json!({ "resourceSpans": [], "n": 2 })));
    assert!(exporter.flush(Duration::from_secs(10)));
    let seen = seen.lock().unwrap();
    assert_eq!(seen.len(), 2);
    assert!(seen[0].starts_with("POST /v1/traces "), "{}", seen[0]);
    assert!(seen[0]
        .to_ascii_lowercase()
        .contains("authorization: bearer planted-secret-77"));
    assert!(seen[1].contains("\"n\":2"));
    assert!(lines.lock().unwrap().is_empty());
}

#[test]
fn a_dead_receiver_costs_one_line_however_many_bodies_fail() {
    let (lines, say) = said();
    let exporter = Exporter::start(dest(closed_port(), 500), 8, say);
    let began = Instant::now();
    for n in 0..4 {
        assert!(exporter.send(json!({ "n": n })));
    }
    assert!(
        began.elapsed() < Duration::from_millis(200),
        "send must not wait"
    );
    assert!(exporter.flush(Duration::from_secs(10)));
    let lines = lines.lock().unwrap();
    assert_eq!(lines.len(), 1, "{lines:?}");
    assert!(
        !lines[0].contains("planted-secret-77") && !lines[0].contains("127.0.0.1"),
        "{lines:?}"
    );
}

#[test]
fn an_error_status_is_one_line_with_the_status_and_nothing_else() {
    let (port, _) = receiver("503 Service Unavailable");
    let (lines, say) = said();
    let exporter = Exporter::start(dest(port, 2000), 8, say);
    exporter.send(json!({}));
    exporter.send(json!({}));
    assert!(exporter.flush(Duration::from_secs(10)));
    let lines = lines.lock().unwrap();
    assert_eq!(lines.len(), 1, "{lines:?}");
    assert!(lines[0].contains("503"), "{lines:?}");
}

#[test]
fn a_hung_receiver_fills_a_bounded_queue_and_the_rest_is_dropped_with_one_line() {
    let l = TcpListener::bind("127.0.0.1:0").unwrap();
    let port = l.local_addr().unwrap().port();
    std::thread::spawn(move || {
        let mut held = Vec::new();
        for s in l.incoming().flatten() {
            held.push(s);
        }
    });
    let (lines, say) = said();
    let exporter = Exporter::start(dest(port, 300), 2, say);
    let accepted = AtomicUsize::new(0);
    let began = Instant::now();
    for n in 0..20 {
        if exporter.send(json!({ "n": n })) {
            accepted.fetch_add(1, Ordering::SeqCst);
        }
    }
    assert!(
        began.elapsed() < Duration::from_millis(250),
        "send must not wait: {:?}",
        began.elapsed()
    );
    let accepted = accepted.load(Ordering::SeqCst);
    assert!(
        (1..=4).contains(&accepted),
        "{accepted} accepted into a queue of 2"
    );
    let dropped_lines = lines
        .lock()
        .unwrap()
        .iter()
        .filter(|l| l.contains("dropped"))
        .count();
    assert_eq!(dropped_lines, 1);
}

#[test]
fn flush_gives_up_at_its_limit_when_the_receiver_hangs() {
    let l = TcpListener::bind("127.0.0.1:0").unwrap();
    let port = l.local_addr().unwrap().port();
    std::thread::spawn(move || {
        let mut held = Vec::new();
        for s in l.incoming().flatten() {
            held.push(s);
        }
    });
    let (_, say) = said();
    let exporter = Exporter::start(dest(port, 5000), 4, say);
    exporter.send(json!({}));
    let began = Instant::now();
    assert!(!exporter.flush(Duration::from_millis(400)));
    assert!(
        began.elapsed() < Duration::from_millis(1500),
        "{:?}",
        began.elapsed()
    );
}
