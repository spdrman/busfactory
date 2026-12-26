#![allow(clippy::disallowed_methods)]
use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};

const UUID: &str = "GPU-80c831e6-d88b-c06e-4ca3-bbc28775618f";
const DAEMON: &str = "{\n    \"runtimes\": {\n        \"nvidia\": {\n            \"args\": [],\n            \"path\": \"nvidia-container-runtime\"\n        }\n    }\n}\n";
const TOML: &str = "disable-require = false\n#swarm-resource = \"DOCKER_RESOURCE_GPU\"\nsupported-driver-capabilities = \"compute,utility\"\n";

struct Host {
    dir: PathBuf,
}

impl Host {
    fn new(name: &str, busy: bool) -> Host {
        let dir = std::env::temp_dir().join(format!("bf-657-{name}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        let bin = dir.join("bin");
        fs::create_dir_all(&bin).unwrap();
        fs::write(dir.join("daemon.json"), DAEMON).unwrap();
        fs::write(dir.join("config.toml"), TOML).unwrap();
        let fake = |name: &str, body: &str| {
            let path = bin.join(name);
            fs::write(&path, format!("#!/bin/sh\n{body}\n")).unwrap();
            Command::new("chmod").arg("+x").arg(&path).status().unwrap();
        };
        fake(
            "nvidia-smi",
            &format!("echo 'GPU 0: NVIDIA GeForce RTX 4060 (UUID: {UUID})'"),
        );
        fake(
            "systemctl",
            &format!("echo \"systemctl $*\" >> {}/calls", dir.display()),
        );
        let ps = if busy {
            "echo depot-home-passenger-1"
        } else {
            "true"
        };
        fake(
            "docker",
            &format!(
                "echo \"docker $*\" >> {d}/calls\ncase \"$1\" in ps) case \"$*\" in *label=depot.managed=true*) {ps};; esac;; info) echo runtime=nvidia;; run) echo \"{UUID}\";; esac",
                d = dir.display()
            ),
        );
        Host { dir }
    }

    fn script() -> PathBuf {
        Path::new(env!("CARGO_MANIFEST_DIR")).join("../../tools/depot-lab/mars-gpu-swarm.sh")
    }

    fn run(&self, phase: &str, extra: &[(&str, &str)]) -> Output {
        let path = format!(
            "{}:{}",
            self.dir.join("bin").display(),
            std::env::var("PATH").unwrap()
        );
        let mut cmd = Command::new("bash");
        cmd.arg(Self::script())
            .arg(phase)
            .env("PATH", path)
            .env("GPU_DAEMON_JSON", self.dir.join("daemon.json"))
            .env("GPU_NVIDIA_TOML", self.dir.join("config.toml"))
            .env("GPU_NOT_ROOT_OK", "1")
            .env("GPU_SETTLE_SECONDS", "0")
            .env("GPU_PROBE_IMAGE", "registry.test/depot-rust:1");
        for (k, v) in extra {
            cmd.env(k, v);
        }
        cmd.output().unwrap()
    }

    fn run_unprivileged(&self, phase: &str, drop_root: bool) -> Output {
        let path = format!(
            "{}:{}",
            self.dir.join("bin").display(),
            std::env::var("PATH").unwrap()
        );
        let mut cmd = if drop_root {
            let mut c = Command::new("setpriv");
            c.args(["--reuid=65534", "--regid=65534", "--clear-groups", "bash"]);
            c
        } else {
            Command::new("bash")
        };
        cmd.arg(Self::script())
            .arg(phase)
            .env("PATH", path)
            .env("GPU_DAEMON_JSON", self.dir.join("daemon.json"))
            .env("GPU_NVIDIA_TOML", self.dir.join("config.toml"))
            .env("GPU_SETTLE_SECONDS", "0")
            .output()
            .unwrap()
    }

    fn read(&self, name: &str) -> String {
        fs::read_to_string(self.dir.join(name)).unwrap_or_default()
    }
}

impl Drop for Host {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.dir);
    }
}

fn text(out: &Output) -> String {
    format!(
        "{}{}",
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    )
}

#[test]
fn check_shows_the_card_and_the_two_files_and_changes_nothing() {
    let host = Host::new("check", false);
    let out = host.run("check", &[]);
    assert!(out.status.success(), "{}", text(&out));
    let shown = text(&out);
    assert!(shown.contains("RTX 4060"), "{shown}");
    assert!(shown.contains("nvidia-container-runtime"), "{shown}");
    assert!(shown.contains("#swarm-resource"), "{shown}");
    assert_eq!(host.read("daemon.json"), DAEMON);
    assert_eq!(host.read("config.toml"), TOML);
    assert!(host.read("calls").is_empty() || !host.read("calls").contains("systemctl"));
}

#[test]
fn apply_advertises_the_card_by_uuid_and_turns_on_the_swarm_resource() {
    let host = Host::new("apply", false);
    let out = host.run("apply", &[]);
    assert!(out.status.success(), "{}", text(&out));
    let daemon: serde_json::Value = serde_json::from_str(&host.read("daemon.json")).unwrap();
    assert_eq!(
        daemon["bus-generic-resources"],
        serde_json::json!([format!("NVIDIA-GPU={UUID}")])
    );
    assert_eq!(daemon["default-runtime"], "nvidia");
    assert_eq!(
        daemon["runtimes"]["nvidia"]["path"],
        "nvidia-container-runtime"
    );
    let toml = host.read("config.toml");
    assert!(
        toml.lines()
            .any(|l| l == "swarm-resource = \"DOCKER_RESOURCE_NVIDIA-GPU\""),
        "{toml}"
    );
    assert!(!toml.contains("#swarm-resource"), "{toml}");
    assert!(
        toml.contains("disable-require = false") && toml.contains("supported-driver-capabilities"),
        "{toml}"
    );
    assert!(host.read("calls").contains("systemctl restart docker"));
    assert!(host
        .read("calls")
        .contains("--gpus all registry.test/depot-rust:1 nvidia-smi -L"));
}

#[test]
fn apply_keeps_a_backup_of_both_files_first() {
    let host = Host::new("backup", false);
    assert!(host.run("apply", &[]).status.success());
    assert_eq!(host.read("daemon.json.before-gpu"), DAEMON);
    assert_eq!(host.read("config.toml.before-gpu"), TOML);
}

#[test]
fn apply_refuses_while_fleet_passengers_run_on_the_bus_and_touches_nothing() {
    let host = Host::new("busy", true);
    assert!(host.read("calls").is_empty());
    let out = host.run("apply", &[]);
    assert!(!out.status.success());
    assert!(text(&out).contains("drain"), "{}", text(&out));
    assert_eq!(host.read("daemon.json"), DAEMON);
    assert_eq!(host.read("config.toml"), TOML);
    assert!(!host.read("calls").contains("systemctl"));
}

#[test]
fn a_second_apply_refuses_instead_of_overwriting_the_backup() {
    let host = Host::new("twice", false);
    assert!(host.run("apply", &[]).status.success());
    let out = host.run("apply", &[]);
    assert!(!out.status.success());
    assert!(text(&out).contains("already applied"), "{}", text(&out));
    assert_eq!(host.read("daemon.json.before-gpu"), DAEMON);
}

#[test]
fn rollback_puts_both_files_back_exactly_and_restarts_docker() {
    let host = Host::new("rollback", false);
    assert!(host.run("apply", &[]).status.success());
    let out = host.run("rollback", &[]);
    assert!(out.status.success(), "{}", text(&out));
    assert_eq!(host.read("daemon.json"), DAEMON);
    assert_eq!(host.read("config.toml"), TOML);
    assert_eq!(
        host.read("calls")
            .matches("systemctl restart docker")
            .count(),
        2
    );
}

#[test]
fn rollback_without_a_backup_fails_and_changes_nothing() {
    let host = Host::new("nobackup", false);
    let out = host.run("rollback", &[]);
    assert!(!out.status.success());
    assert_eq!(host.read("daemon.json"), DAEMON);
    assert!(!host.read("calls").contains("systemctl"));
}

#[test]
fn without_root_apply_and_rollback_stop_before_touching_anything() {
    let host = Host::new("notroot", false);
    let is_root = String::from_utf8_lossy(&Command::new("id").arg("-u").output().unwrap().stdout)
        .trim()
        == "0";
    if is_root {
        Command::new("chmod")
            .arg("-R")
            .arg("a+rwX")
            .arg(&host.dir)
            .status()
            .unwrap();
    }
    for phase in ["apply", "rollback"] {
        let out = host.run_unprivileged(phase, is_root);
        assert!(!out.status.success(), "{phase}: {}", text(&out));
        assert!(text(&out).contains("sudo"), "{phase}: {}", text(&out));
    }
    assert_eq!(host.read("daemon.json"), DAEMON);
    assert_eq!(host.read("config.toml"), TOML);
    assert!(!host.read("calls").contains("systemctl"));
}

#[test]
fn the_default_runtime_can_be_left_out_when_the_real_run_shows_it_is_not_needed() {
    let host = Host::new("nodefault", false);
    assert!(host
        .run("apply", &[("GPU_DEFAULT_RUNTIME", "0")])
        .status
        .success());
    let daemon: serde_json::Value = serde_json::from_str(&host.read("daemon.json")).unwrap();
    assert!(daemon.get("default-runtime").is_none());
    assert!(daemon.get("bus-generic-resources").is_some());
}
