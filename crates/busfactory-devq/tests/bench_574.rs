use std::sync::Mutex;

use async_trait::async_trait;
use busfactory_devq::bench::{hook_script, pause, resume, BenchSpec};
use busfactory_devq_core::probe::{HostShell, HostSpec};

struct Node {
    availability: String,
    owner: String,
    tasks: Vec<&'static str>,
    polls: usize,
}

struct Swarm {
    node: Mutex<Node>,
    log: Mutex<Vec<String>>,
    drained_after: usize,
}

#[async_trait]
impl HostShell for Swarm {
    async fn run(&self, host: &HostSpec, command: &str) -> Result<String, String> {
        assert_eq!(host.name, "higara", "{command}");
        self.log.lock().unwrap().push(command.to_owned());
        let mut node = self.node.lock().unwrap();
        if command.starts_with("docker node inspect") {
            return Ok(format!("n7 {} {}\n", node.availability, node.owner));
        }
        if command.starts_with("docker node ps") {
            node.polls += 1;
            return Ok(if node.polls >= self.drained_after {
                "devq-guard-mars.1\n".to_owned()
            } else {
                node.tasks.iter().map(|t| format!("{t}\n")).collect()
            });
        }
        if command.starts_with("docker node update --availability pause") {
            node.availability = "pause".into();
            node.owner = command.split("devq.paused_by=").nth(1).unwrap().split_whitespace().next().unwrap().to_owned();
        }
        if command.starts_with("docker node update --availability active") {
            node.availability = "active".into();
            node.owner.clear();
        }
        Ok(String::new())
    }

    async fn run_with_input(&self, host: &HostSpec, command: &str, _input: &str) -> Result<String, String> {
        self.run(host, command).await
    }

    async fn tcp_open(&self, _address: &str, _port: u16) -> bool {
        true
    }
}

fn swarm(availability: &str, owner: &str, drained_after: usize) -> Swarm {
    Swarm {
        node: Mutex::new(Node {
            availability: availability.into(),
            owner: owner.into(),
            tasks: vec!["devq-pool-j1-a1.1", "devq-guard-mars.1"],
            polls: 0,
        }),
        log: Mutex::default(),
        drained_after,
    }
}

fn spec(job: &str) -> BenchSpec {
    BenchSpec {
        manager: HostSpec { name: "higara".into(), ssh: Some("rom@higara".into()), address: None },
        hostname: "mars".into(),
        job: job.into(),
        wait_tries: 4,
        wait_delay_ms: 0,
    }
}

fn updates(shell: &Swarm) -> Vec<String> {
    shell.log.lock().unwrap().iter().filter(|c| c.starts_with("docker node update")).cloned().collect()
}

#[tokio::test]
async fn pausing_stops_new_tasks_waits_for_the_pool_to_drain_and_resuming_puts_the_node_back() {
    let shell = swarm("active", "", 3);
    let done = pause(&shell, &spec("bench-1")).await.unwrap();
    assert_eq!(done, ["inspect", "pause", "drained"]);
    assert_eq!(shell.node.lock().unwrap().availability, "pause");
    assert_eq!(updates(&shell), ["docker node update --availability pause --label-add devq.paused_by=bench-1 n7"]);
    assert!(shell.node.lock().unwrap().polls >= 3);

    resume(&shell, &spec("bench-1")).await.unwrap();
    assert_eq!(shell.node.lock().unwrap().availability, "active");
    assert_eq!(updates(&shell)[1], "docker node update --availability active --label-rm devq.paused_by n7");
}

#[tokio::test]
async fn the_guard_service_does_not_count_as_pool_work() {
    let shell = swarm("active", "", 1);
    pause(&shell, &spec("bench-1")).await.unwrap();
    assert_eq!(shell.node.lock().unwrap().polls, 1);
}

#[tokio::test]
async fn a_pool_that_never_drains_releases_the_pause_this_job_took() {
    let shell = swarm("active", "", 99);
    let failure = pause(&shell, &spec("bench-1")).await.unwrap_err();
    assert_eq!(failure.step, "drained");
    assert_eq!(shell.node.lock().unwrap().availability, "active");
    assert!(shell.node.lock().unwrap().owner.is_empty());
}

#[tokio::test]
async fn a_node_paused_by_another_job_is_left_alone() {
    let shell = swarm("pause", "bench-2", 1);
    let failure = pause(&shell, &spec("bench-1")).await.unwrap_err();
    assert_eq!(failure.step, "inspect");
    assert!(failure.why.contains("bench-2"));
    assert!(updates(&shell).is_empty());
}

#[tokio::test]
async fn a_node_an_operator_paused_is_left_alone_and_never_resumed() {
    let shell = swarm("pause", "", 1);
    let failure = pause(&shell, &spec("bench-1")).await.unwrap_err();
    assert_eq!(failure.step, "inspect");
    assert!(updates(&shell).is_empty());
    resume(&shell, &spec("bench-1")).await.unwrap();
    assert!(updates(&shell).is_empty());
    assert_eq!(shell.node.lock().unwrap().availability, "pause");
}

#[tokio::test]
async fn only_the_job_that_paused_the_node_resumes_it() {
    let shell = swarm("pause", "bench-1", 1);
    let done = resume(&shell, &spec("bench-2")).await.unwrap();
    assert_eq!(done, ["inspect", "not ours"]);
    assert!(updates(&shell).is_empty());
    assert_eq!(shell.node.lock().unwrap().availability, "pause");
}

#[tokio::test]
async fn pausing_twice_for_the_same_job_is_allowed_and_resuming_twice_is_harmless() {
    let shell = swarm("active", "", 1);
    pause(&shell, &spec("bench-1")).await.unwrap();
    pause(&shell, &spec("bench-1")).await.unwrap();
    resume(&shell, &spec("bench-1")).await.unwrap();
    resume(&shell, &spec("bench-1")).await.unwrap();
    assert_eq!(shell.node.lock().unwrap().availability, "active");
}

#[tokio::test]
async fn a_job_name_that_could_break_out_of_a_label_is_refused_before_anything_runs() {
    let shell = swarm("active", "", 1);
    let failure = pause(&shell, &spec("x; docker swarm leave --force")).await.unwrap_err();
    assert_eq!(failure.step, "job");
    assert!(shell.log.lock().unwrap().is_empty());
}

#[test]
fn the_hook_script_takes_pause_or_resume_and_a_job_and_talks_to_the_manager_only() {
    let script = hook_script("rom@higara", "mars");
    assert!(script.starts_with("#!/bin/sh"));
    assert!(script.contains("rom@higara"));
    assert!(script.contains("docker node ps mars"));
    assert!(script.contains("--label-add devq.paused_by="));
    assert!(script.contains("--label-rm devq.paused_by"));
    assert!(script.contains("pause|resume"));
}
