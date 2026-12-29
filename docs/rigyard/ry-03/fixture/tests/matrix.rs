use std::fs;
use std::io::Write;
use std::path::Path;
use std::process::Command;

use ry03_fixture::identity_line;

fn env_u64(key: &str, default: u64) -> u64 {
    std::env::var(key)
        .ok()
        .and_then(|value| value.parse().ok())
        .unwrap_or(default)
}

fn read_trimmed(path: &str) -> String {
    fs::read_to_string(path)
        .unwrap_or_default()
        .trim()
        .to_string()
}

#[test]
fn pass_one() {
    assert_eq!(2 + 2, 4);
}

#[test]
fn pass_identity() {
    let run_id = std::env::var("RY03_RUN_ID").unwrap_or_default();
    let cwd = std::env::current_dir().unwrap_or_default();
    let uid = fs::read_to_string("/proc/self/status")
        .unwrap_or_default()
        .lines()
        .find(|line| line.starts_with("Uid:"))
        .and_then(|line| line.split_whitespace().nth(1))
        .unwrap_or("")
        .to_string();
    let lines = [
        identity_line("hostname", &read_trimmed("/proc/sys/kernel/hostname")),
        identity_line("osrelease", &read_trimmed("/proc/sys/kernel/osrelease")),
        identity_line("pid1", &read_trimmed("/proc/1/comm")),
        identity_line("dockerenv", &Path::new("/.dockerenv").exists().to_string()),
        identity_line(
            "containerenv",
            &Path::new("/run/.containerenv").exists().to_string(),
        ),
        identity_line("cwd", &cwd.display().to_string()),
        identity_line("uid", &uid),
        identity_line("run_id", &run_id),
    ];
    for line in lines {
        println!("{line}");
    }
}

#[test]
fn fail_one() {
    assert_eq!(1 + 1, 3, "ry03 expected failure");
}

#[test]
fn slow_one() {
    let secs = env_u64("RY03_SLOW_SECS", 30).to_string();
    let run_id = std::env::var("RY03_RUN_ID").unwrap_or_else(|_| "none".to_string());
    let canary = format!("ry03-canary-{run_id}");
    let host = read_trimmed("/proc/sys/kernel/hostname");
    fs::write(format!("/tmp/{canary}"), &host).unwrap();
    println!("RY03-SLOW start host={host}");
    std::io::stdout().flush().unwrap();
    let status = Command::new("sh")
        .args(["-c", "sleep \"$1\"", &canary, &secs])
        .status()
        .unwrap();
    println!("RY03-SLOW end ok={}", status.success());
    assert!(status.success());
}

#[test]
fn heavy_output() {
    let lines = env_u64("RY03_HEAVY_LINES", 20000);
    let stdout = std::io::stdout();
    let stderr = std::io::stderr();
    for index in 0..lines {
        let mut out = stdout.lock();
        writeln!(out, "OUT {index:06} ünï🦀").unwrap();
        drop(out);
        let mut err = stderr.lock();
        writeln!(err, "ERR {index:06} ünï🦀").unwrap();
    }
    let mut out = stdout.lock();
    out.write_all(b"RY03-BAD \xff\xfe end\n").unwrap();
    writeln!(out, "RY03-DONE").unwrap();
    out.flush().unwrap();
}

#[test]
fn edit_files() {
    for name in [
        "tracked.txt",
        "untracked.txt",
        "ignored.log",
        "delete_me.txt",
        "remote_new.txt",
    ] {
        let seen = fs::read_to_string(name)
            .map(|text| text.lines().next().unwrap_or("").to_string())
            .unwrap_or_else(|_| "ABSENT".to_string());
        println!("RY03-SEEN {name}={seen}");
    }
    let mut tracked = fs::OpenOptions::new()
        .append(true)
        .create(true)
        .open("tracked.txt")
        .unwrap();
    writeln!(tracked, "edited-by-remote").unwrap();
    fs::write("remote_new.txt", "created-by-remote\n").unwrap();
    fs::write("ignored.log", "written-by-remote-ignored\n").unwrap();
    let _ = fs::remove_file("delete_me.txt");
    let mib = env_u64("RY03_PAYLOAD_MIB", 0);
    if mib > 0 {
        let mut state: u64 = 0x9E3779B97F4A7C15;
        let mut payload = fs::File::create("payload.bin").unwrap();
        let mut block = vec![0u8; 1 << 20];
        for _ in 0..mib {
            for byte in block.iter_mut() {
                state ^= state << 13;
                state ^= state >> 7;
                state ^= state << 17;
                *byte = state as u8;
            }
            payload.write_all(&block).unwrap();
        }
    }
    println!("RY03-DONE");
}
