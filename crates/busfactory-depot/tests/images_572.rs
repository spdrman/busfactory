use std::sync::Mutex;

use async_trait::async_trait;
use busfactory_depot::images::{
    build_and_push, choose_builder, with_images, BuildRequest, BuildTarget, Built,
};
use busfactory_depot_core::config::DepotConfig;
use busfactory_depot_core::probe::{HostReport, HostShell, HostSpec};
use busfactory_depot_core::Arch;

const DIGEST: &str = "higara:5000/depot-rust@sha256:0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef";

fn read(path: &str) -> String {
    std::fs::read_to_string(format!("{}/../../{path}", env!("CARGO_MANIFEST_DIR")))
        .unwrap_or_else(|e| panic!("{path}: {e}"))
}

#[test]
fn the_rust_image_copies_dot_cargo_before_it_builds_so_the_private_index_resolves() {
    let file = read("docker/depot-rust/Dockerfile");
    let copy = file.find("COPY .cargo").expect("COPY .cargo");
    let build = file.find("cargo build").expect("cargo build");
    assert!(copy < build);
}

#[test]
fn the_playwright_image_is_built_on_a_base_you_give_it_and_runs_the_runner_as_10001() {
    let file = read("docker/depot-playwright/Dockerfile");
    assert!(
        file.contains("ARG BASE\n"),
        "BASE has no default, the image already on the hosts is named at build time"
    );
    assert!(file.contains("FROM ${BASE}"));
    assert!(file.contains("COPY .cargo"));
    assert!(file.contains("/usr/local/bin/depot-runner"));
    assert!(file.contains("USER 10001:10001"));
    assert!(file.contains("useradd --uid 10001"));
}

fn spec(name: &str) -> HostSpec {
    HostSpec {
        name: name.into(),
        ssh: Some(format!("rom@{name}")),
        address: None,
    }
}

fn report(
    name: &str,
    arch: Option<Arch>,
    reachable: bool,
    supported: bool,
) -> (HostSpec, HostReport) {
    let r = HostReport {
        name: name.into(),
        reachable,
        problem: None,
        arch,
        cpus: Some(4),
        memory_bytes: None,
        docker_version: None,
        docker_supported: Some(supported),
        docker_root_dir: None,
        daemon: None,
        runtime: None,
        swarm: None,
        ports: Vec::new(),
        spec: None,
    };
    (spec(name), r)
}

#[test]
fn a_builder_is_a_reachable_host_of_the_right_architecture_that_is_not_a_benchmark_host_when_there_is_a_choice(
) {
    let hosts = [
        report("mercury", Some(Arch::Arm64), true, true),
        report("macbook", Some(Arch::Arm64), true, true),
        report("mars", Some(Arch::Amd64), true, true),
        report("old", Some(Arch::Amd64), true, false),
        report("dead", Some(Arch::Amd64), false, true),
    ];
    let bench = ["mercury".to_owned()];
    let (arm, on_bench) = choose_builder(&hosts, &bench, Arch::Arm64).unwrap();
    assert_eq!((arm.name.as_str(), on_bench), ("macbook", false));
    let (x86, _) = choose_builder(&hosts, &bench, Arch::Amd64).unwrap();
    assert_eq!(x86.name, "mars");
    let only = [report("mercury", Some(Arch::Arm64), true, true)];
    let (arm, on_bench) = choose_builder(&only, &bench, Arch::Arm64).unwrap();
    assert_eq!((arm.name.as_str(), on_bench), ("mercury", true));
    assert!(choose_builder(&only, &bench, Arch::Amd64).is_none());
}

struct Script {
    arch_answer: &'static str,
    digest_answer: &'static str,
    calls: Mutex<Vec<String>>,
}

#[async_trait]
impl HostShell for Script {
    async fn run(&self, _host: &HostSpec, command: &str) -> Result<String, String> {
        self.calls.lock().unwrap().push(command.to_owned());
        Ok(if command.contains("{{.Architecture}}") {
            self.arch_answer.into()
        } else if command.contains("RepoDigests") {
            self.digest_answer.into()
        } else {
            String::new()
        })
    }

    async fn tcp_open(&self, _address: &str, _port: u16) -> bool {
        true
    }
}

fn script() -> Script {
    Script { arch_answer: "arm64\n", digest_answer: "higara:5000/depot-rust@sha256:0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef\n", calls: Mutex::default() }
}

fn target(benchmark_host: bool) -> BuildTarget {
    BuildTarget {
        alias: "rust-arm64".into(),
        arch: Arch::Arm64,
        dockerfile: "docker/depot-rust/Dockerfile".into(),
        repository: "depot-rust".into(),
        tag: "1".into(),
        base: None,
        builder: spec("macbook"),
        benchmark_host,
    }
}

fn request(queue: Option<&str>) -> BuildRequest {
    BuildRequest {
        root: "/src/busfactory".into(),
        registry: "higara:5000".into(),
        queue: queue.map(Into::into),
    }
}

#[tokio::test]
async fn the_image_is_built_on_the_builder_checked_for_its_architecture_pushed_and_pinned_by_digest(
) {
    let shell = script();
    let built = build_and_push(&shell, &request(None), &target(false))
        .await
        .unwrap();
    assert_eq!(
        built,
        Built {
            alias: "rust-arm64".into(),
            arch: Arch::Arm64,
            reference: DIGEST.into()
        }
    );
    let calls = shell.calls.lock().unwrap().clone();
    assert!(calls[0].contains("cd /src/busfactory"));
    assert!(calls[0].contains("docker --host ssh://rom@macbook build -f docker/depot-rust/Dockerfile -t higara:5000/depot-rust:1 ."));
    let order: Vec<usize> = ["build", "{{.Architecture}}", " push ", "RepoDigests"]
        .iter()
        .map(|n| {
            calls
                .iter()
                .position(|c| c.contains(n))
                .unwrap_or_else(|| panic!("no {n}"))
        })
        .collect();
    assert!(order.windows(2).all(|w| w[0] < w[1]), "{order:?}");
}

#[tokio::test]
async fn an_image_of_the_wrong_architecture_is_never_pushed() {
    let shell = Script {
        arch_answer: "amd64\n",
        ..script()
    };
    let failure = build_and_push(&shell, &request(None), &target(false))
        .await
        .unwrap_err();
    assert_eq!(failure.step, "arch");
    assert!(!shell
        .calls
        .lock()
        .unwrap()
        .iter()
        .any(|c| c.contains(" push ")));
}

#[tokio::test]
async fn a_digest_that_is_not_pinned_in_the_fleet_registry_is_refused() {
    let shell = Script {
        digest_answer: "other:5000/depot-rust@sha256:abc\n",
        ..script()
    };
    let failure = build_and_push(&shell, &request(None), &target(false))
        .await
        .unwrap_err();
    assert_eq!(failure.step, "digest");
}

#[tokio::test]
async fn a_build_on_a_benchmark_host_goes_through_the_queue_and_without_one_it_is_refused() {
    let shell = script();
    build_and_push(
        &shell,
        &request(Some("bench-queue.sh run fleet-rust-arm64 --")),
        &target(true),
    )
    .await
    .unwrap();
    let calls = shell.calls.lock().unwrap().clone();
    assert!(
        calls[0].starts_with("bench-queue.sh run fleet-rust-arm64 -- sh -c "),
        "{}",
        calls[0]
    );
    assert!(calls[0].contains("docker --host ssh://rom@macbook build"));
    assert!(calls[1..].iter().all(|c| !c.contains("bench-queue.sh")));

    let none = script();
    let failure = build_and_push(&none, &request(None), &target(true))
        .await
        .unwrap_err();
    assert_eq!(failure.step, "build");
    assert!(none.calls.lock().unwrap().is_empty());
}

#[tokio::test]
async fn a_base_image_is_passed_as_a_build_argument_and_a_local_builder_needs_no_host_flag() {
    let shell = script();
    let mut t = target(false);
    t.base = Some("depot-lane:1".into());
    t.builder = HostSpec {
        name: "local".into(),
        ssh: None,
        address: None,
    };
    build_and_push(&shell, &request(None), &t).await.unwrap();
    let build = shell.calls.lock().unwrap()[0].clone();
    assert!(build.contains("--build-arg BASE=depot-lane:1"));
    assert!(!build.contains("--host"));
}

#[test]
fn the_aliases_and_per_architecture_profiles_are_written_into_the_coordinator_config_and_parse() {
    let config = "[fleet]\nname = \"home\"\n\n[images.rust]\nreference = \"higara:5000/depot-rust@sha256:1111111111111111111111111111111111111111111111111111111111111111\"\n";
    let built = [
        Built {
            alias: "rust-arm64".into(),
            arch: Arch::Arm64,
            reference: DIGEST.into(),
        },
        Built {
            alias: "playwright-arm64".into(),
            arch: Arch::Arm64,
            reference: DIGEST.replace("depot-rust", "depot-pw"),
        },
    ];
    let out = with_images(config, &built).unwrap();
    let parsed = DepotConfig::parse(&out).unwrap();
    assert_eq!(parsed.fleet.name, "home");
    assert!(parsed.images.contains_key("rust"));
    assert_eq!(parsed.images["rust-arm64"].reference, DIGEST);
    assert_eq!(parsed.images["rust-arm64"].platform.arch, Arch::Arm64);
    assert_eq!(
        parsed.profiles["unit-test-arm64"].image.as_deref(),
        Some("rust-arm64")
    );
    assert_eq!(
        parsed.profiles["build-arm64"].image.as_deref(),
        Some("rust-arm64")
    );
    assert_eq!(
        parsed.profiles["e2e-arm64"].image.as_deref(),
        Some("playwright-arm64")
    );
    assert_eq!(parsed.profiles["e2e-arm64"].cpu, "4");
    let again = with_images(&out, &built).unwrap();
    assert_eq!(DepotConfig::parse(&again).unwrap(), parsed);
}

#[test]
fn a_reference_that_is_not_pinned_by_digest_never_reaches_the_config() {
    let bad = [Built {
        alias: "rust-arm64".into(),
        arch: Arch::Arm64,
        reference: "higara:5000/depot-rust:1".into(),
    }];
    assert!(with_images("", &bad).is_err());
}

#[tokio::test]
async fn a_registry_repository_tag_or_ssh_target_that_could_become_shell_syntax_builds_nothing() {
    for bad in [
        "x; touch /tmp/pwned",
        "x$(id)",
        "x`id`",
        "-x",
        "x y",
        "x'",
        "x\nid",
        "",
    ] {
        for field in ["registry", "repository", "tag", "ssh"] {
            let shell = script();
            let mut request = request(None);
            let mut t = target(false);
            let value = bad.to_owned();
            match field {
                "registry" => request.registry = value,
                "repository" => t.repository = value,
                "tag" => t.tag = value,
                _ => t.builder.ssh = Some(value),
            }
            let failure = build_and_push(&shell, &request, &t).await.unwrap_err();
            assert_eq!(failure.step, "input", "{field} {bad:?}");
            assert!(shell.calls.lock().unwrap().is_empty(), "{field} {bad:?}");
        }
    }
}

#[tokio::test]
async fn an_ordinary_registry_repository_tag_and_ssh_target_still_build() {
    let shell = script();
    let mut request = request(None);
    request.registry = "higara.lab:5000".into();
    let mut t = target(false);
    t.repository = "fleet/depot-rust".into();
    t.tag = "1.2_rc-3".into();
    t.builder.ssh = Some("rom@mars.lab:22".into());
    let failure = build_and_push(&shell, &request, &t).await;
    if let Err(failure) = failure {
        assert_ne!(failure.step, "input");
    }
    assert!(shell.calls.lock().unwrap()[0].contains("docker --host ssh://rom@mars.lab:22 build"));
}
