//! #474 (J5): the session starts and reaches its first paint in a pty, plain and with all three
//! control flags on. A write to an unregistered key (ctrl:scroll:log:x) used to end it.
#![cfg(unix)]

mod common;

use std::fs::File;
use std::io::Read;
use std::process::Stdio;
use std::sync::mpsc;
use std::time::{Duration, Instant};

use busfactory_testkit::xdg_temp;
use common::command;
use rustix::pty::{grantpt, openpt, ptsname, unlockpt, OpenptFlags};
use rustix::termios::{tcsetwinsize, Winsize};

fn first_paint(flags: &[&str]) -> (String, bool) {
    let home = xdg_temp();
    let master = openpt(OpenptFlags::RDWR | OpenptFlags::NOCTTY).unwrap();
    grantpt(&master).unwrap();
    unlockpt(&master).unwrap();
    tcsetwinsize(
        &master,
        Winsize {
            ws_row: 40,
            ws_col: 120,
            ws_xpixel: 0,
            ws_ypixel: 0,
        },
    )
    .unwrap();
    let name = ptsname(&master, Vec::new()).unwrap();
    let slave = || {
        std::fs::OpenOptions::new()
            .read(true)
            .write(true)
            .open(name.to_str().unwrap())
            .unwrap()
    };
    let mut child = command(home.path())
        .args(flags)
        .env("TERM", "xterm-256color")
        .stdin(Stdio::from(slave()))
        .stdout(Stdio::from(slave()))
        .stderr(Stdio::from(slave()))
        .spawn()
        .unwrap();
    let (tx, rx) = mpsc::channel();
    let mut reader = File::from(master);
    std::thread::spawn(move || {
        let mut buf = [0u8; 4096];
        while let Ok(n) = reader.read(&mut buf) {
            if n == 0 || tx.send(buf[..n].to_vec()).is_err() {
                break;
            }
        }
    });
    let mut out = Vec::new();
    let until = Instant::now() + Duration::from_secs(20);
    while Instant::now() < until && out.len() < 400 {
        if let Ok(chunk) = rx.recv_timeout(Duration::from_millis(200)) {
            out.extend(chunk);
        }
    }
    std::thread::sleep(Duration::from_secs(1));
    while let Ok(chunk) = rx.try_recv() {
        out.extend(chunk);
    }
    let alive = child.try_wait().unwrap().is_none();
    let _ = child.kill();
    let _ = child.wait();
    (String::from_utf8_lossy(&out).into_owned(), alive)
}

#[test]
fn j474_a_plain_start_in_a_pty_reaches_its_first_paint() {
    let (out, alive) = first_paint(&[]);
    assert!(out.len() >= 400, "nothing was painted: {out:?}");
    assert!(!out.contains("unregistered key"), "{out}");
    assert!(alive, "the session ended on its own: {out}");
}

#[test]
fn j474_a_start_with_all_three_control_flags_reaches_its_first_paint() {
    let (out, alive) = first_paint(&[
        "--control-attach",
        "--control-present",
        "--control-permission",
    ]);
    assert!(out.len() >= 400, "nothing was painted: {out:?}");
    assert!(!out.contains("unregistered key"), "{out}");
    assert!(alive, "the session ended on its own: {out}");
}
