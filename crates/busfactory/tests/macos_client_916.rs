#![cfg(target_os = "linux")]

use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};

use sha2::{Digest, Sha256};
use tempfile::TempDir;

const ROOT: &str = concat!(env!("CARGO_MANIFEST_DIR"), "/../..");

fn tool(dir: &Path, name: &str, body: &str) {
    fs::create_dir_all(dir).unwrap();
    let path = dir.join(name);
    fs::write(&path, format!("#!/bin/sh\n{body}")).unwrap();
    fs::set_permissions(&path, fs::Permissions::from_mode(0o755)).unwrap();
}

struct Bench {
    root: TempDir,
}

impl Bench {
    fn new(cargo_body: &str) -> Self {
        let root = TempDir::new().unwrap();
        let bin = root.path().join("bin");
        let log = root.path().join("log");
        fs::write(root.path().join("free"), "40").unwrap();
        tool(
            &bin,
            "cargo",
            &cargo_body.replace("LOG", &log.display().to_string()),
        );
        tool(
            &bin,
            "nice",
            &format!(
                "echo \"nice $*\" >> {log}\nshift 2\nexec \"$@\"\n",
                log = log.display()
            ),
        );
        tool(&bin, "codesign", "exit 0\n");
        tool(&bin, "shasum", "shift 2\nexec sha256sum \"$@\"\n");
        tool(&bin, "git", "echo abc123def456\n");
        Self { root }
    }

    fn building() -> Self {
        Self::new(
            "echo \"cargo $* commit=$BUSFACTORY_COMMIT\" >> LOG\nmkdir -p \"$CARGO_TARGET_DIR/release\"\nprintf '#!/bin/sh\\necho \"busfactory 0.4.4 (commit abc123def456)\"\\n' > \"$CARGO_TARGET_DIR/release/busfactory\"\nchmod 755 \"$CARGO_TARGET_DIR/release/busfactory\"\n",
        )
    }

    fn path(&self, name: &str) -> PathBuf {
        self.root.path().join(name)
    }

    fn run(&self, env: &[(&str, &str)]) -> Output {
        let mut command = Command::new("bash");
        command
            .arg(format!("{ROOT}/tools/macos-client.sh"))
            .arg(self.path("out"))
            .env_clear()
            .env(
                "PATH",
                format!("{}:/usr/bin:/bin", self.path("bin").display()),
            )
            .env("CARGO_TARGET_DIR", self.path("target"))
            .env("BUSFACTORY_MAC_FREE_PERCENT_FILE", self.path("free"))
            .env("BUSFACTORY_MAC_WATCH_SECONDS", "1");
        for (key, value) in env {
            command.env(key, value);
        }
        command.output().unwrap()
    }

    fn log(&self) -> String {
        fs::read_to_string(self.path("log")).unwrap_or_default()
    }
}

fn said(out: &Output) -> String {
    format!(
        "status {:?}\n{}\n{}",
        out.status,
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    )
}

#[test]
fn the_script_exists_and_is_executable_916() {
    let script = format!("{ROOT}/tools/macos-client.sh");
    let meta = fs::metadata(&script).unwrap_or_else(|_| panic!("{script} does not exist"));
    assert_eq!(meta.permissions().mode() & 0o111, 0o111);
}

#[test]
fn it_does_not_start_cargo_under_15_percent_free_916() {
    for value in ["14", "0", "plenty", ""] {
        let bench = Bench::building();
        fs::write(bench.path("free"), value).unwrap();
        let out = bench.run(&[]);
        assert_eq!(out.status.code(), Some(3), "{value:?}: {}", said(&out));
        assert!(said(&out).contains("15"), "{}", said(&out));
        assert_eq!(bench.log(), "", "{value:?}");
        assert!(!bench.path("out").exists());
    }
}

#[test]
fn it_starts_cargo_at_exactly_15_percent_free_916() {
    let bench = Bench::building();
    fs::write(bench.path("free"), "15").unwrap();
    let out = bench.run(&[]);
    assert_eq!(out.status.code(), Some(0), "{}", said(&out));
}

#[test]
fn it_runs_the_one_capped_release_build_of_the_client_916() {
    let bench = Bench::building();
    let out = bench.run(&[]);
    assert_eq!(out.status.code(), Some(0), "{}", said(&out));
    let log = bench.log();
    assert!(
        log.contains("nice -n 10 cargo build --release --locked -j 2 -p busfactory"),
        "{log}"
    );
    assert!(log.contains("commit=abc123def456"), "{log}");
    assert_eq!(
        log.lines().filter(|l| l.starts_with("cargo build")).count(),
        1,
        "{log}"
    );
}

#[test]
fn it_stages_the_binary_with_its_hash_and_installs_nothing_else_916() {
    let bench = Bench::building();
    let out = bench.run(&[]);
    assert_eq!(out.status.code(), Some(0), "{}", said(&out));
    let dir = bench.path("out/busfactory-macos-abc123def456");
    let built = dir.join("busfactory");
    assert_eq!(
        fs::metadata(&built).unwrap().permissions().mode() & 0o777,
        0o755
    );
    let sum = format!("{:x}", Sha256::digest(fs::read(&built).unwrap()));
    assert_eq!(
        fs::read_to_string(dir.join("busfactory.sha256")).unwrap(),
        format!("{sum}  busfactory\n")
    );
    let mut names: Vec<String> = fs::read_dir(&dir)
        .unwrap()
        .map(|e| e.unwrap().file_name().into_string().unwrap())
        .collect();
    names.sort();
    assert_eq!(names, ["busfactory", "busfactory.sha256"]);
    assert!(said(&out).contains("install it yourself"), "{}", said(&out));
}

#[test]
fn it_stops_its_own_cargo_when_free_memory_drops_under_15_percent_916() {
    let bench = Bench::new(
        "echo \"cargo $*\" >> LOG\necho 9 > \"$BUSFACTORY_MAC_FREE_PERCENT_FILE\"\nsleep 30\n",
    );
    let started = std::time::Instant::now();
    let out = bench.run(&[]);
    assert_eq!(out.status.code(), Some(4), "{}", said(&out));
    assert!(started.elapsed().as_secs() < 20, "{}", said(&out));
    assert!(said(&out).contains("retry with -j 1"), "{}", said(&out));
    assert!(!bench.path("out").exists());
}

#[test]
fn a_failed_build_stages_nothing_916() {
    let bench = Bench::new("exit 101\n");
    let out = bench.run(&[]);
    assert_eq!(out.status.code(), Some(101), "{}", said(&out));
    assert!(!bench.path("out").exists());
}

#[test]
fn deploy_md_documents_the_command_and_keeps_the_fallback_916() {
    let text = fs::read_to_string(format!("{ROOT}/docs/depot/DEPLOY.md")).unwrap();
    let section = text
        .split("### The macOS client of busfactory")
        .nth(1)
        .unwrap()
        .split("### The macOS client of Rigyard")
        .next()
        .unwrap();
    assert!(section.contains("tools/macos-client.sh"));
    assert!(section.contains("owner-approved 2027-01-01"));
    assert!(section.contains("Actions are off until a release"));
    assert!(section.contains("release.yml"));
}
