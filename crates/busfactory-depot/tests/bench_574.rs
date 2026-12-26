#![allow(clippy::disallowed_methods)]
use std::sync::Mutex;

use async_trait::async_trait;
use busfactory_depot::bench::{hook_script, pause, resume, BenchSpec};
use busfactory_depot_core::probe::{HostShell, HostSpec};

struct Bus {
    availability: String,
    owner: String,
    tasks: Vec<&'static str>,
    polls: usize,
}

struct Swarm {
    bus: Mutex<Bus>,
    log: Mutex<Vec<String>>,
    drained_after: usize,
}

#[async_trait]
impl HostShell for Swarm {
    async fn run(&self, host: &HostSpec, command: &str) -> Result<String, String> {
        assert_eq!(host.name, "higara", "{command}");
        self.log.lock().unwrap().push(command.to_owned());
        let mut bus = self.bus.lock().unwrap();
        if command.starts_with("docker node inspect") {
            return Ok(format!("n7 {} {}\n", bus.availability, bus.owner));
        }
        if command.starts_with("docker node ps") {
            bus.polls += 1;
            return Ok(if bus.polls >= self.drained_after {
                "depot-guard-mars.1\n".to_owned()
            } else {
                bus.tasks.iter().map(|t| format!("{t}\n")).collect()
            });
        }
        if command.starts_with("docker node update --availability pause") {
            bus.availability = "pause".into();
            bus.owner = command
                .split("depot.paused_by=")
                .nth(1)
                .unwrap()
                .split_whitespace()
                .next()
                .unwrap()
                .to_owned();
        }
        if command.starts_with("docker node update --availability active") {
            bus.availability = "active".into();
            bus.owner.clear();
        }
        Ok(String::new())
    }

    async fn run_with_input(
        &self,
        host: &HostSpec,
        command: &str,
        _input: &str,
    ) -> Result<String, String> {
        self.run(host, command).await
    }

    async fn tcp_open(&self, _address: &str, _port: u16) -> bool {
        true
    }
}

fn swarm(availability: &str, owner: &str, drained_after: usize) -> Swarm {
    Swarm {
        bus: Mutex::new(Bus {
            availability: availability.into(),
            owner: owner.into(),
            tasks: vec!["depot-fleet-j1-a1.1", "depot-guard-mars.1"],
            polls: 0,
        }),
        log: Mutex::default(),
        drained_after,
    }
}

fn spec(passenger: &str) -> BenchSpec {
    BenchSpec {
        manager: HostSpec {
            name: "higara".into(),
            ssh: Some("rom@higara".into()),
            address: None,
        },
        hostname: "mars".into(),
        passenger: passenger.into(),
        wait_tries: 4,
        wait_delay_ms: 0,
    }
}

fn updates(shell: &Swarm) -> Vec<String> {
    shell
        .log
        .lock()
        .unwrap()
        .iter()
        .filter(|c| c.starts_with("docker node update"))
        .cloned()
        .collect()
}

#[tokio::test]
async fn pausing_stops_new_tasks_waits_for_the_fleet_to_drain_and_resuming_puts_the_bus_back() {
    let shell = swarm("active", "", 3);
    let done = pause(&shell, &spec("bench-1")).await.unwrap();
    assert_eq!(done, ["inspect", "pause", "drained"]);
    assert_eq!(shell.bus.lock().unwrap().availability, "pause");
    assert_eq!(
        updates(&shell),
        ["docker node update --availability pause --label-add depot.paused_by=bench-1 n7"]
    );
    assert!(shell.bus.lock().unwrap().polls >= 3);

    resume(&shell, &spec("bench-1")).await.unwrap();
    assert_eq!(shell.bus.lock().unwrap().availability, "active");
    assert_eq!(
        updates(&shell)[1],
        "docker node update --availability active --label-rm depot.paused_by n7"
    );
}

#[tokio::test]
async fn the_guard_service_does_not_count_as_fleet_work() {
    let shell = swarm("active", "", 1);
    pause(&shell, &spec("bench-1")).await.unwrap();
    assert_eq!(shell.bus.lock().unwrap().polls, 1);
}

#[tokio::test]
async fn a_fleet_that_never_drains_releases_the_pause_this_passenger_took() {
    let shell = swarm("active", "", 99);
    let failure = pause(&shell, &spec("bench-1")).await.unwrap_err();
    assert_eq!(failure.step, "drained");
    assert_eq!(shell.bus.lock().unwrap().availability, "active");
    assert!(shell.bus.lock().unwrap().owner.is_empty());
}

#[tokio::test]
async fn a_bus_paused_by_another_passenger_is_left_alone() {
    let shell = swarm("pause", "bench-2", 1);
    let failure = pause(&shell, &spec("bench-1")).await.unwrap_err();
    assert_eq!(failure.step, "inspect");
    assert!(failure.why.contains("bench-2"));
    assert!(updates(&shell).is_empty());
}

#[tokio::test]
async fn a_bus_an_operator_paused_is_left_alone_and_never_resumed() {
    let shell = swarm("pause", "", 1);
    let failure = pause(&shell, &spec("bench-1")).await.unwrap_err();
    assert_eq!(failure.step, "inspect");
    assert!(updates(&shell).is_empty());
    resume(&shell, &spec("bench-1")).await.unwrap();
    assert!(updates(&shell).is_empty());
    assert_eq!(shell.bus.lock().unwrap().availability, "pause");
}

#[tokio::test]
async fn only_the_passenger_that_paused_the_bus_resumes_it() {
    let shell = swarm("pause", "bench-1", 1);
    let done = resume(&shell, &spec("bench-2")).await.unwrap();
    assert_eq!(done, ["inspect", "not ours"]);
    assert!(updates(&shell).is_empty());
    assert_eq!(shell.bus.lock().unwrap().availability, "pause");
}

#[tokio::test]
async fn pausing_twice_for_the_same_passenger_is_allowed_and_resuming_twice_is_harmless() {
    let shell = swarm("active", "", 1);
    pause(&shell, &spec("bench-1")).await.unwrap();
    pause(&shell, &spec("bench-1")).await.unwrap();
    resume(&shell, &spec("bench-1")).await.unwrap();
    resume(&shell, &spec("bench-1")).await.unwrap();
    assert_eq!(shell.bus.lock().unwrap().availability, "active");
}

#[tokio::test]
async fn a_passenger_name_that_could_break_out_of_a_label_is_refused_before_anything_runs() {
    let shell = swarm("active", "", 1);
    let failure = pause(&shell, &spec("x; docker swarm leave --force"))
        .await
        .unwrap_err();
    assert_eq!(failure.step, "passenger");
    assert!(shell.log.lock().unwrap().is_empty());
}

#[test]
fn the_hook_script_takes_pause_or_resume_and_a_passenger_and_talks_to_the_manager_only() {
    let script = hook_script("rom@higara", "mars").unwrap();
    assert!(script.starts_with("#!/bin/sh"));
    assert!(script.contains("'rom@higara'"));
    assert!(script.contains("docker node ps mars"));
    assert!(script.contains("--label-add depot.paused_by="));
    assert!(script.contains("--label-rm depot.paused_by"));
    assert!(script.contains("pause|resume"));
}

#[test]
fn the_hook_script_refuses_a_bus_name_or_ssh_target_that_could_inject() {
    assert!(hook_script("rom@higara", "mars; rm x").is_err());
    assert!(hook_script("rom@higara", "$(id)").is_err());
    assert!(hook_script("-oProxyCommand=x", "mars").is_err());
    let quoted = hook_script("rom@h'; id #", "mars").unwrap();
    assert!(quoted.contains("manager='rom@h'\\''; id #'"), "{quoted}");
}

fn run_hook(fake_ssh: &str, phase: &str) -> (i32, String) {
    use std::os::unix::fs::PermissionsExt;
    let dir = tempfile::tempdir().unwrap();
    let bin = dir.path().join("bin");
    std::fs::create_dir(&bin).unwrap();
    let ssh = bin.join("ssh");
    std::fs::write(&ssh, fake_ssh).unwrap();
    std::fs::set_permissions(&ssh, std::fs::Permissions::from_mode(0o755)).unwrap();
    let hook = dir.path().join("hook.sh");
    std::fs::write(&hook, hook_script("rom@higara", "mars").unwrap()).unwrap();
    let out = std::process::Command::new("sh")
        .arg(&hook)
        .args([phase, "passenger-1"])
        .env("PATH", format!("{}:/usr/bin:/bin", bin.display()))
        .output()
        .unwrap();
    (
        out.status.code().unwrap_or(-1),
        String::from_utf8_lossy(&out.stderr).into_owned(),
    )
}

#[test]
fn a_manager_that_cannot_be_asked_never_lets_the_benchmark_start() {
    let (code, said) = run_hook("#!/bin/sh\nexit 255\n", "pause");
    assert_eq!(code, 75, "{said}");
    assert!(said.contains("could not ask the manager"), "{said}");
}

#[test]
fn an_ssh_that_dies_while_listing_the_bus_is_not_read_as_nothing_running() {
    let fake = "#!/bin/sh\ncase \"$*\" in\n*inspect*) echo 'n7 active';;\n*update*) exit 0;;\n*) exit 255;;\nesac\n";
    let (code, said) = run_hook(fake, "pause");
    assert_eq!(code, 75, "{said}");
    assert!(said.contains("the benchmark does not start"), "{said}");
}

#[test]
fn a_bus_with_no_fleet_work_lets_the_benchmark_start() {
    let fake = "#!/bin/sh\ncase \"$*\" in\n*inspect*) echo 'n7 active';;\n*ps*) echo depot-guard-mars.1;;\n*) exit 0;;\nesac\n";
    let (code, said) = run_hook(fake, "pause");
    assert_eq!(code, 0, "{said}");
}

#[tokio::test]
async fn a_bus_name_with_shell_syntax_is_refused_before_anything_runs() {
    let swarm = swarm("active", "", 1);
    let mut spec = spec("passenger-1");
    spec.hostname = "mars; reboot".into();
    let failure = pause(&swarm, &spec).await.unwrap_err();
    assert_eq!(failure.step, "hostname");
    assert!(swarm.log.lock().unwrap().is_empty());
}
