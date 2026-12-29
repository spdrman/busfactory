#![cfg(target_os = "linux")]

use std::net::{TcpListener, TcpStream, UdpSocket};
use std::os::unix::net::UnixStream;
use std::path::Path;

use busfactory_rigyard_launch::net::connections;

fn own() -> Vec<(i32, String)> {
    vec![(std::process::id() as i32, "t".to_owned())]
}

fn seen(prefix: &str, port: u16) -> bool {
    connections(Path::new("/proc"), &own())
        .iter()
        .any(|l| l.starts_with(prefix) && l.contains(&format!("127.0.0.1:{port}")))
}

#[test]
fn an_open_loopback_connection_is_seen_and_gone_after_it_closes_858() {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let port = listener.local_addr().unwrap().port();
    assert!(!seen("tcp ", port), "a listener alone is not a connection");
    let client = TcpStream::connect(("127.0.0.1", port)).unwrap();
    let (server, _) = listener.accept().unwrap();
    assert!(seen("tcp ", port));
    let lines = connections(Path::new("/proc"), &own());
    assert!(lines
        .iter()
        .any(|l| l.contains(&format!("pid {}", std::process::id()))));
    drop((client, server));
    assert!(!seen("tcp ", port));
}

#[test]
fn a_connected_udp_socket_is_seen_858() {
    let a = UdpSocket::bind("127.0.0.1:0").unwrap();
    let b = UdpSocket::bind("127.0.0.1:0").unwrap();
    let port_b = b.local_addr().unwrap().port();
    assert!(!seen("udp ", port_b));
    a.connect(("127.0.0.1", port_b)).unwrap();
    assert!(seen("udp ", port_b));
}

#[test]
fn unix_sockets_are_not_network_connections_858() {
    let (a, b) = UnixStream::pair().unwrap();
    assert!(connections(Path::new("/proc"), &own())
        .iter()
        .all(|l| !l.starts_with("unix")));
    drop((a, b));
}

#[test]
fn a_process_with_no_sockets_adds_nothing_858() {
    let mut child = std::process::Command::new("sleep")
        .arg("30")
        .spawn()
        .unwrap();
    let pids = vec![(child.id() as i32, "sleep".to_owned())];
    assert!(connections(Path::new("/proc"), &pids).is_empty());
    child.kill().unwrap();
    child.wait().unwrap();
}
