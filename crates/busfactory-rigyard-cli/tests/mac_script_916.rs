#![cfg(target_os = "linux")]

use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};

use sha2::{Digest, Sha256};
use tempfile::TempDir;

const SCRIPT: &str = concat!(
    env!("CARGO_MANIFEST_DIR"),
    "/../../tools/rigyard-mac-client.sh"
);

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
    fn new(with_codesign: bool) -> Self {
        let root = TempDir::new().unwrap();
        let bin = root.path().join("bin");
        let log = root.path().join("log");
        tool(
            &bin,
            "cargo",
            &format!(
                "echo \"cargo $*\" >> {log}\nmkdir -p \"$CARGO_TARGET_DIR/release\"\ncase \"$*\" in *rigyard-wrap*) name=rigyard-wrap ;; *) name=rigyard ;; esac\nprintf '#!/bin/sh\\necho \"rigyard 0.4.2 client-only (busfactory)\"\\n' > \"$CARGO_TARGET_DIR/release/$name\"\nchmod 755 \"$CARGO_TARGET_DIR/release/$name\"\n",
                log = log.display()
            ),
        );
        tool(&bin, "shasum", "shift 2\nexec sha256sum \"$@\"\n");
        if with_codesign {
            tool(
                &bin,
                "codesign",
                &format!(
                    "echo \"codesign $*\" >> {log}\ncase \"$1\" in\n  --verify) [ -e {signed} ] || [ -e {always} ] && [ ! -e {never} ] ;;\n  --force) : > {signed} ;;\nesac\n",
                    log = log.display(),
                    signed = root.path().join("signed").display(),
                    always = root.path().join("verifies").display(),
                    never = root.path().join("never").display()
                ),
            );
        }
        Self { root }
    }

    fn path(&self, name: &str) -> PathBuf {
        self.root.path().join(name)
    }

    fn run(&self, env: &[(&str, &str)]) -> Output {
        let mut command = Command::new("bash");
        command
            .arg(SCRIPT)
            .arg(self.path("out"))
            .env_clear()
            .env(
                "PATH",
                format!("{}:/usr/bin:/bin", self.path("bin").display()),
            )
            .env("CARGO_TARGET_DIR", self.path("target"))
            .env("RIGYARD_MAC_FREE_MIB", "8192")
            .env("RIGYARD_MAC_FREE_CPUS", "3");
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
fn it_builds_on_macos_only_and_says_so_916() {
    let bench = Bench::new(false);
    let out = bench.run(&[]);
    assert_eq!(out.status.code(), Some(2), "{}", said(&out));
    assert!(said(&out).contains("macOS only"), "{}", said(&out));
    assert_eq!(bench.log(), "");
    assert!(!bench.path("out").exists());
}

#[test]
fn it_does_not_start_cargo_when_the_mac_has_less_than_4_gib_free_916() {
    let bench = Bench::new(true);
    let out = bench.run(&[("RIGYARD_MAC_FREE_MIB", "4095")]);
    assert_eq!(out.status.code(), Some(3), "{}", said(&out));
    assert!(said(&out).contains("4096 MiB"), "{}", said(&out));
    assert_eq!(bench.log(), "");
    assert!(!bench.path("out").exists());
}

#[test]
fn it_does_not_start_cargo_when_less_than_one_cpu_is_free_916() {
    let bench = Bench::new(true);
    let out = bench.run(&[("RIGYARD_MAC_FREE_CPUS", "0.99")]);
    assert_eq!(out.status.code(), Some(3), "{}", said(&out));
    assert!(said(&out).contains("1 CPU"), "{}", said(&out));
    assert_eq!(bench.log(), "");
}

#[test]
fn it_counts_what_the_build_itself_takes_before_it_starts_cargo_916() {
    for (key, value) in [
        ("RIGYARD_MAC_FREE_MIB", "6143"),
        ("RIGYARD_MAC_FREE_CPUS", "2.99"),
        ("RIGYARD_MAC_FREE_MIB", "plenty"),
    ] {
        let bench = Bench::new(true);
        let out = bench.run(&[(key, value)]);
        assert_eq!(out.status.code(), Some(3), "{key}={value}: {}", said(&out));
        assert_eq!(bench.log(), "", "{key}={value}");
    }
}

#[test]
fn a_relative_out_dir_is_read_from_where_the_script_is_started_916() {
    let bench = Bench::new(true);
    fs::write(bench.path("verifies"), "").unwrap();
    let out = Command::new("bash")
        .arg(SCRIPT)
        .arg("out")
        .current_dir(bench.root.path())
        .env_clear()
        .env(
            "PATH",
            format!("{}:/usr/bin:/bin", bench.path("bin").display()),
        )
        .env("CARGO_TARGET_DIR", bench.path("target"))
        .env("RIGYARD_MAC_FREE_MIB", "8192")
        .env("RIGYARD_MAC_FREE_CPUS", "3")
        .output()
        .unwrap();
    assert_eq!(out.status.code(), Some(0), "{}", said(&out));
    assert!(bench.path("out/rigyard").is_file(), "{}", said(&out));
}

#[test]
fn it_builds_the_client_only_binary_in_two_jobs_and_stages_it_916() {
    let bench = Bench::new(true);
    fs::write(bench.path("verifies"), "").unwrap();
    let out = bench.run(&[]);
    assert_eq!(out.status.code(), Some(0), "{}", said(&out));
    assert!(
        bench.log().contains(
            "cargo build --release --locked -p busfactory-rigyard-cli --features client-only -j 2"
        ),
        "{}",
        bench.log()
    );
    let built = bench.path("out/rigyard");
    assert_eq!(
        fs::metadata(&built).unwrap().permissions().mode() & 0o777,
        0o755
    );
    let sum = format!("{:x}", Sha256::digest(fs::read(&built).unwrap()));
    assert_eq!(
        fs::read_to_string(bench.path("out/rigyard.sha256")).unwrap(),
        format!("{sum}  rigyard\n")
    );
    assert_eq!(
        fs::read_to_string(bench.path("out/rigyard.version")).unwrap(),
        "rigyard 0.4.2 client-only (busfactory)\n"
    );
    assert!(!bench.path("out/.rigyard.new").exists());
    assert!(!bench.log().contains("--force"), "{}", bench.log());
}

#[test]
fn it_signs_ad_hoc_only_when_the_signature_does_not_verify_916() {
    let bench = Bench::new(true);
    let out = bench.run(&[]);
    assert_eq!(out.status.code(), Some(0), "{}", said(&out));
    let log = bench.log();
    assert_eq!(
        log.matches("codesign --force --sign - ").count(),
        1,
        "{log}"
    );
    assert!(log.matches("codesign --verify").count() >= 2, "{log}");
    assert!(bench.path("out/rigyard").is_file());
}

#[test]
fn it_never_puts_an_unsigned_file_in_place_916() {
    let bench = Bench::new(true);
    fs::write(bench.path("never"), "").unwrap();
    let out = bench.run(&[]);
    assert_ne!(out.status.code(), Some(0), "{}", said(&out));
    assert!(!bench.path("out/rigyard").exists());
}

#[test]
fn it_renames_into_place_so_a_running_file_keeps_its_bytes_916() {
    let bench = Bench::new(true);
    fs::write(bench.path("verifies"), "").unwrap();
    fs::create_dir_all(bench.path("out")).unwrap();
    fs::write(bench.path("out/rigyard"), "old build").unwrap();
    fs::hard_link(bench.path("out/rigyard"), bench.path("still-running")).unwrap();
    let out = bench.run(&[]);
    assert_eq!(out.status.code(), Some(0), "{}", said(&out));
    assert_eq!(
        fs::read_to_string(bench.path("still-running")).unwrap(),
        "old build"
    );
    assert_ne!(
        fs::read_to_string(bench.path("out/rigyard")).unwrap(),
        "old build"
    );
}

#[test]
fn it_installs_nothing_outside_the_directory_it_is_given_916() {
    let bench = Bench::new(true);
    fs::write(bench.path("verifies"), "").unwrap();
    let out = bench.run(&[]);
    assert_eq!(out.status.code(), Some(0), "{}", said(&out));
    let mut names: Vec<String> = fs::read_dir(bench.path("out"))
        .unwrap()
        .map(|e| e.unwrap().file_name().into_string().unwrap())
        .collect();
    names.sort();
    assert_eq!(
        names,
        [
            "rigyard",
            "rigyard-wrap",
            "rigyard-wrap.sha256",
            "rigyard.sha256",
            "rigyard.version"
        ]
    );
}

#[test]
fn it_builds_and_stages_the_wrapper_beside_the_client_917() {
    let bench = Bench::new(true);
    fs::write(bench.path("verifies"), "").unwrap();
    let out = bench.run(&[]);
    assert_eq!(out.status.code(), Some(0), "{}", said(&out));
    assert!(
        bench.log().contains(
            "cargo build --release --locked -p busfactory-rigyard-offrig --bin rigyard-wrap -j 2"
        ),
        "{}",
        bench.log()
    );
    let wrapper = bench.path("out/rigyard-wrap");
    assert_eq!(
        fs::metadata(&wrapper).unwrap().permissions().mode() & 0o777,
        0o755
    );
    let sum = format!("{:x}", Sha256::digest(fs::read(&wrapper).unwrap()));
    assert_eq!(
        fs::read_to_string(bench.path("out/rigyard-wrap.sha256")).unwrap(),
        format!("{sum}  rigyard-wrap\n")
    );
    assert!(!bench.path("out/.rigyard-wrap.new").exists());
}

#[test]
fn it_puts_neither_binary_in_place_when_the_wrapper_cannot_be_signed_917() {
    let bench = Bench::new(true);
    fs::write(bench.path("never"), "").unwrap();
    let out = bench.run(&[]);
    assert_ne!(out.status.code(), Some(0), "{}", said(&out));
    assert!(!bench.path("out/rigyard").exists());
    assert!(!bench.path("out/rigyard-wrap").exists());
}
