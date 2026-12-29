#![cfg(target_os = "linux")]

mod common;

use std::collections::BTreeMap;
use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::path::Path;
use std::process::Command;

use busfactory_rigyard_launch::report::Peaks;
use busfactory_rigyard_launch::tree::{descendants, Proc};
use common::*;
use nix::sys::signal::{kill, Signal};
use nix::unistd::Pid;

fn me() -> i32 {
    std::process::id() as i32
}

fn proc_of(pid: i32, state: char, comm: &str, rss: u64, threads: u32) -> Proc {
    Proc {
        pid,
        ppid: 1,
        state,
        comm: comm.into(),
        rss_bytes: rss,
        threads,
    }
}

fn kill_all(found: &[Proc]) {
    for p in found {
        let _ = kill(Pid::from_raw(p.pid), Signal::SIGKILL);
    }
}

#[test]
fn children_and_grandchildren_are_listed_and_nothing_else_858() {
    let mut child = Command::new("sh")
        .args(["-c", "sleep 30 & wait"])
        .spawn()
        .unwrap();
    let proc_dir = Path::new("/proc");
    assert!(wait_until(|| {
        let names: Vec<String> = descendants(proc_dir, me())
            .into_iter()
            .map(|p| p.comm)
            .collect();
        names.iter().any(|n| n == "sh") && names.iter().any(|n| n == "sleep")
    }));
    let found = descendants(proc_dir, me());
    let names: Vec<&str> = found.iter().map(|p| p.comm.as_str()).collect();
    assert!(
        names.contains(&"sh") && names.contains(&"sleep"),
        "{names:?}"
    );
    let shell = found.iter().find(|p| p.comm == "sh").unwrap();
    let sleeper = found.iter().find(|p| p.comm == "sleep").unwrap();
    assert_eq!(shell.ppid, me());
    assert_eq!(sleeper.ppid, shell.pid);
    assert!(found.iter().all(|p| p.pid != me() && p.pid != 1));
    assert!(sleeper.rss_bytes > 0 && sleeper.threads == 1);
    kill_all(&found);
    child.wait().unwrap();
}

#[test]
fn a_process_that_ended_but_was_not_reaped_shows_as_a_zombie_858() {
    let mut child = Command::new("true").spawn().unwrap();
    let pid = child.id() as i32;
    assert!(wait_until(|| descendants(Path::new("/proc"), me())
        .iter()
        .any(|p| p.pid == pid && p.state == 'Z')));
    child.wait().unwrap();
    assert!(descendants(Path::new("/proc"), me())
        .iter()
        .all(|p| p.pid != pid));
}

#[test]
fn a_name_with_spaces_and_parentheses_is_parsed_858() {
    let dir = tempfile::tempdir().unwrap();
    let source = ["/bin/sleep", "/usr/bin/sleep"]
        .iter()
        .find(|p| Path::new(p).exists())
        .unwrap();
    let odd = dir.path().join("a b)(c d");
    fs::copy(source, &odd).unwrap();
    fs::set_permissions(&odd, fs::Permissions::from_mode(0o755)).unwrap();
    let mut child = Command::new(&odd).arg("30").spawn().unwrap();
    let pid = child.id() as i32;
    assert!(wait_until(|| descendants(Path::new("/proc"), me())
        .iter()
        .any(|p| p.pid == pid && p.comm == "a b)(c d")));
    let found = descendants(Path::new("/proc"), me());
    let p = found.iter().find(|p| p.pid == pid).unwrap();
    let (parent, state) = (p.ppid, p.state);
    child.kill().unwrap();
    child.wait().unwrap();
    assert_eq!(parent, me());
    assert_ne!(state, 'Z');
}

#[test]
fn a_root_that_does_not_exist_has_no_descendants_858() {
    assert!(descendants(Path::new("/proc"), 4_000_000).is_empty());
    assert!(descendants(Path::new("/nonexistent-proc"), me()).is_empty());
}

#[test]
fn peaks_keep_the_highest_count_per_name_and_ignore_zombies_858() {
    let mut peaks = Peaks::default();
    peaks.observe(&[
        proc_of(10, 'S', "rustc", 100, 4),
        proc_of(11, 'R', "rustc", 200, 2),
        proc_of(12, 'S', "cc", 50, 1),
        proc_of(13, 'Z', "rustc", 999, 9),
    ]);
    peaks.observe(&[proc_of(10, 'S', "rustc", 120, 4)]);
    peaks.observe(&[
        proc_of(20, 'S', "cc", 10, 1),
        proc_of(21, 'S', "cc", 10, 1),
        proc_of(22, 'S', "cc", 10, 1),
    ]);
    let want: BTreeMap<String, u32> = [("rustc".to_owned(), 2), ("cc".to_owned(), 3)].into();
    assert_eq!(peaks.by_comm, want);
    assert_eq!(peaks.procs, 3);
    assert_eq!(peaks.threads, 7);
    assert_eq!(peaks.rss_bytes, 350);
    assert_eq!(peaks.samples, 3);
}
