use std::sync::Mutex;

use async_trait::async_trait;
use busfactory_depot::join::{join, JoinSpec};
use busfactory_depot_core::defaults::{FleetDefaults, Reserve, SHIPPED};
use busfactory_depot_core::probe::{HostShell, HostSpec};

const TOKEN: &str = "SWMTKN-1-secretsecretsecret";

type Answer = Box<dyn Fn(&str, &str, &str) -> Result<String, String> + Send + Sync>;

struct Script {
    answer: Answer,
    calls: Mutex<Vec<(String, String, String)>>,
}

#[async_trait]
impl HostShell for Script {
    async fn run(&self, host: &HostSpec, command: &str) -> Result<String, String> {
        self.run_with_input(host, command, "").await
    }

    async fn run_with_input(
        &self,
        host: &HostSpec,
        command: &str,
        input: &str,
    ) -> Result<String, String> {
        self.calls
            .lock()
            .unwrap()
            .push((host.name.clone(), command.to_owned(), input.to_owned()));
        (self.answer)(&host.name, command, input)
    }

    async fn tcp_open(&self, _address: &str, _port: u16) -> bool {
        true
    }
}

impl Script {
    fn new(
        answer: impl Fn(&str, &str, &str) -> Result<String, String> + Send + Sync + 'static,
    ) -> Self {
        Self {
            answer: Box::new(answer),
            calls: Mutex::default(),
        }
    }

    fn log(&self) -> Vec<(String, String, String)> {
        self.calls.lock().unwrap().clone()
    }

    fn commands(&self) -> Vec<String> {
        self.log()
            .into_iter()
            .map(|(h, c, _)| format!("{h}: {c}"))
            .collect()
    }

    fn ran(&self, host: &str, needle: &str) -> bool {
        self.log()
            .iter()
            .any(|(h, c, _)| h == host && c.contains(needle))
    }
}

fn spec() -> JoinSpec {
    JoinSpec {
        manager: HostSpec {
            name: "higara".into(),
            ssh: Some("rom@higara".into()),
            address: None,
        },
        manager_address: "192.168.0.10".into(),
        bus: HostSpec {
            name: "mars".into(),
            ssh: Some("rom@mars".into()),
            address: None,
        },
        hostname: "mars".into(),
        reserve: Reserve {
            cpus: 1,
            memory: "4GiB".into(),
        },
        label: "depot.enabled=true".into(),
        helper_image: "alpine:3.20".into(),
        guard_image: None,
        wait_tries: 3,
        wait_delay_ms: 0,
    }
}

struct World {
    member: &'static str,
    buses: &'static str,
    buses_after_join: &'static str,
    running_after: usize,
    proof_ok: bool,
}

impl Default for World {
    fn default() -> Self {
        Self {
            member: "inactive",
            buses: "m1 higara Ready\n",
            buses_after_join: "m1 higara Ready\nn7 mars Ready\n",
            running_after: 1,
            proof_ok: true,
        }
    }
}

fn world(w: World) -> Script {
    let polls = Mutex::new(0usize);
    let joined = Mutex::new(false);
    Script::new(move |host, command, _input| {
        Ok(match (host, command) {
            ("mars", c) if c.starts_with("docker info") => format!("{}\n", w.member),
            ("mars", c) if c.contains("docker swarm join") => {
                *joined.lock().unwrap() = true;
                "This bus joined a swarm as a worker.\n".into()
            }
            ("higara", c) if c.starts_with("docker swarm join-token") => format!("{TOKEN}\n"),
            ("higara", c) if c.starts_with("docker node ls") => if *joined.lock().unwrap() {
                w.buses_after_join
            } else {
                w.buses
            }
            .into(),
            ("higara", c)
                if c.starts_with("docker service ps") && c.contains("depot-proof-mars") =>
            {
                if w.proof_ok {
                    "Complete 1 second ago \n".into()
                } else {
                    "Failed 1 second ago \"task failed\"\n".into()
                }
            }
            ("higara", c) if c.starts_with("docker service ps") => {
                let mut n = polls.lock().unwrap();
                *n += 1;
                if *n >= w.running_after {
                    "Running 2 seconds ago\n".into()
                } else {
                    "Pending 1 second ago\n".into()
                }
            }
            _ => String::new(),
        })
    })
}

#[tokio::test]
async fn a_fresh_bus_joins_gets_a_guard_proves_itself_and_only_then_is_labelled() {
    let shell = world(World::default());
    let done = join(&shell, &spec()).await.unwrap();
    assert_eq!(
        done,
        [
            "state",
            "stale",
            "token",
            "join",
            "guard",
            "guard running",
            "proof passenger",
            "label"
        ]
    );
    let commands = shell.commands();
    let at = |needle: &str| {
        commands
            .iter()
            .position(|c| c.contains(needle))
            .unwrap_or_else(|| panic!("no {needle}"))
    };
    assert!(at("docker swarm join-token") < at("docker swarm join --token"));
    assert!(at("depot-guard-mars") < at("depot-proof-mars"));
    assert!(at("depot-proof-mars") < at("--label-add depot.enabled=true n7"));
    assert_eq!(
        commands.last().unwrap(),
        "higara: docker node update --label-add depot.enabled=true n7"
    );
    assert!(commands
        .iter()
        .any(|c| c.starts_with("higara: docker service rm depot-proof-mars")));
    let proof = commands
        .iter()
        .find(|c| c.contains("service create") && c.contains("depot-proof-mars"))
        .unwrap();
    assert!(proof.contains("--mode replicated-job"), "{proof}");
    assert!(proof.contains("--detach "), "{proof}");
    assert!(!proof.contains("--detach=false"), "{proof}");
    assert!(
        proof.contains("--constraint node.hostname==mars"),
        "{proof}"
    );
}

#[tokio::test]
async fn the_bus_token_reaches_the_bus_on_stdin_and_nowhere_else() {
    let shell = world(World::default());
    join(&shell, &spec()).await.unwrap();
    for (host, command, input) in shell.log() {
        assert!(!command.contains(TOKEN), "{command}");
        if input.contains(TOKEN) {
            assert_eq!(host, "mars");
            assert!(command.contains("read -r"));
            assert!(command.contains("192.168.0.10:2377"));
        }
    }
    assert!(shell.log().iter().any(|(_, _, i)| i.contains(TOKEN)));
}

#[tokio::test]
async fn a_bus_that_is_already_a_member_skips_the_token_and_the_join() {
    let shell = world(World {
        member: "active",
        buses: "m1 higara Ready\nn7 mars Ready\n",
        ..World::default()
    });
    let done = join(&shell, &spec()).await.unwrap();
    assert_eq!(
        done,
        [
            "state",
            "stale",
            "guard",
            "guard running",
            "proof passenger",
            "label"
        ]
    );
    assert!(!shell.ran("higara", "join-token"));
    assert!(!shell.ran("mars", "docker swarm join"));
}

#[tokio::test]
async fn a_swarm_state_that_is_neither_inactive_nor_active_stops_at_once() {
    let shell = world(World {
        member: "error",
        ..World::default()
    });
    let failure = join(&shell, &spec()).await.unwrap_err();
    assert_eq!(failure.step, "state");
    assert_eq!(shell.log().len(), 1);
}

#[tokio::test]
async fn a_stale_down_bus_of_the_same_name_is_removed_and_nothing_else_is() {
    let shell = world(World {
        buses: "m1 higara Ready\nold1 mars Down\nold2 mars Down\nx9 other Down\nr3 mars-b Ready\n",
        buses_after_join: "m1 higara Ready\nx9 other Down\nn7 mars Ready\n",
        ..World::default()
    });
    join(&shell, &spec()).await.unwrap();
    assert!(shell.ran("higara", "docker node rm old1"));
    assert!(shell.ran("higara", "docker node rm old2"));
    assert!(!shell.ran("higara", "docker node rm x9"));
    assert!(!shell.ran("higara", "docker node rm r3"));
    let commands = shell.commands();
    let rm = commands
        .iter()
        .position(|c| c.contains("docker node rm old1"))
        .unwrap();
    let join_at = commands
        .iter()
        .position(|c| c.contains("docker swarm join --token"))
        .unwrap();
    assert!(rm < join_at);
}

#[tokio::test]
async fn a_ready_bus_of_that_name_that_does_not_know_it_is_a_member_is_not_guessed_at() {
    let shell = world(World {
        buses: "n7 mars Ready\n",
        ..World::default()
    });
    let failure = join(&shell, &spec()).await.unwrap_err();
    assert_eq!(failure.step, "stale");
    assert!(failure.why.contains("mars"));
    assert!(!shell.ran("mars", "docker swarm join"));
}

#[tokio::test]
async fn the_guard_is_waited_for_a_few_times_and_a_guard_that_never_runs_stops_before_the_label() {
    let slow = world(World {
        running_after: 3,
        ..World::default()
    });
    join(&slow, &spec()).await.unwrap();

    let never = world(World {
        running_after: 99,
        ..World::default()
    });
    let failure = join(&never, &spec()).await.unwrap_err();
    assert_eq!(failure.step, "guard running");
    assert!(!never.ran("higara", "depot-proof-mars"));
    assert!(!never.ran("higara", "--label-add"));
}

#[tokio::test]
async fn a_proof_passenger_that_fails_is_cleaned_up_and_leaves_the_bus_unlabelled() {
    let shell = world(World {
        proof_ok: false,
        ..World::default()
    });
    let failure = join(&shell, &spec()).await.unwrap_err();
    assert_eq!(failure.step, "proof passenger");
    assert!(failure.why.contains("task failed"));
    assert!(shell.ran("higara", "docker service rm depot-proof-mars"));
    assert!(!shell.ran("higara", "--label-add"));
}

#[tokio::test]
async fn the_guard_reserves_what_the_defaults_say_for_the_class_of_the_host() {
    let defaults =
        FleetDefaults::layered(SHIPPED, Some("[hosts.mars]\nclass = \"laptop\"\n"), None).unwrap();
    let mut s = spec();
    s.reserve = defaults.reserve_for("mars").clone();
    let shell = world(World::default());
    join(&shell, &s).await.unwrap();
    let guard = shell
        .commands()
        .into_iter()
        .find(|c| c.contains("service create") && c.contains("depot-guard-mars"))
        .unwrap();
    assert!(
        guard.contains("--reserve-cpu 2 --reserve-memory 8GiB"),
        "{guard}"
    );
    assert!(guard.contains("--constraint node.hostname==mars"));
    assert!(guard.contains("--label depot.guard=true"));
    assert!(guard.contains("alpine:3.20 sleep infinity"));
}

#[tokio::test]
async fn a_guard_image_makes_the_guard_run_the_probe_for_its_own_bus_667() {
    let mut s = spec();
    s.guard_image = Some("registry:5000/depot-guard@sha256:abc".into());
    let shell = world(World::default());
    join(&shell, &s).await.unwrap();
    let guard = shell
        .commands()
        .into_iter()
        .find(|c| c.contains("service create") && c.contains("depot-guard-mars"))
        .unwrap();
    assert!(guard.contains("--env BUS_ID={{.Node.ID}}"), "{guard}");
    assert!(
        guard.contains("--env DEPOT_CONFIG=/etc/depot/config.toml"),
        "{guard}"
    );
    assert!(
        guard.contains("--config source=depot-guard-config,target=/etc/depot/config.toml"),
        "{guard}"
    );
    assert!(
        guard.contains("--config source=depot-ca,target=/etc/depot/ca.pem"),
        "{guard}"
    );
    assert!(
        guard.contains("--secret source=depot-guard-token,target=depot-guard-token"),
        "{guard}"
    );
    assert!(
        guard.contains(
            "registry:5000/depot-guard@sha256:abc sh -c 'busfactory depot probe --bus \"$BUS_ID\"'"
        ),
        "{guard}"
    );
    assert!(!guard.contains("sleep infinity"), "{guard}");
    let update = shell
        .commands()
        .into_iter()
        .find(|c| c.contains("service update") && c.contains("--image"))
        .unwrap();
    assert!(
        update.contains("--image registry:5000/depot-guard@sha256:abc"),
        "{update}"
    );
    assert!(update.contains("--args"), "{update}");
    assert!(update.contains("busfactory depot probe --bus"), "{update}");
    assert!(update.contains("BUS_ID={{.Node.ID}}"), "{update}");
    assert!(
        update.contains("DEPOT_CONFIG=/etc/depot/config.toml"),
        "{update}"
    );
    assert!(
        update.contains("secret depot-guard-token depot-guard-token"),
        "{update}"
    );
    assert!(
        update.contains("config depot-guard-config /etc/depot/config.toml"),
        "{update}"
    );
    assert!(
        update.contains("config depot-ca /etc/depot/ca.pem"),
        "{update}"
    );
}

#[tokio::test]
async fn a_guard_image_with_shell_characters_is_refused_before_anything_runs_667() {
    let mut s = spec();
    s.guard_image = Some("img; touch /tmp/pwned".into());
    let shell = world(World::default());
    assert!(join(&shell, &s).await.is_err());
    assert!(shell.log().iter().all(|(_, c, _)| !c.contains("pwned")));
}

const HOSTILE: [&str; 7] = [
    "mars; touch /tmp/pwned",
    "mars$(id)",
    "mars`id`",
    "-mars",
    "mars x",
    "mars'",
    "",
];

#[tokio::test]
async fn a_value_that_could_become_shell_syntax_stops_the_join_before_any_command_runs() {
    for bad in HOSTILE {
        for field in ["hostname", "address", "label", "image", "reserve"] {
            let shell = world(World::default());
            let mut s = spec();
            let value = bad.to_owned();
            match field {
                "hostname" => s.hostname = value,
                "address" => s.manager_address = value,
                "label" => s.label = value,
                "image" => s.helper_image = value,
                _ => s.reserve.memory = value,
            }
            let failure = join(&shell, &s).await.unwrap_err();
            assert_eq!(failure.step, "input", "{field} {bad:?}");
            assert!(
                shell.log().is_empty(),
                "{field} {bad:?}: {:?}",
                shell.commands()
            );
        }
    }
}

#[tokio::test]
async fn a_bus_id_from_the_swarm_listing_that_is_not_plain_is_never_put_into_a_command() {
    let shell = world(World {
        buses: "x;touch_pwned mars Down\n",
        ..World::default()
    });
    let failure = join(&shell, &spec()).await.unwrap_err();
    assert_eq!(failure.step, "stale");
    assert!(!shell.commands().iter().any(|c| c.contains("touch_pwned")));

    let ready = world(World {
        buses_after_join: "m1 higara Ready\n$(id) mars Ready\n",
        ..World::default()
    });
    let failure = join(&ready, &spec()).await.unwrap_err();
    assert_eq!(failure.step, "label");
    assert!(!ready.commands().iter().any(|c| c.contains("$(id)")));
}

#[tokio::test]
async fn ordinary_names_labels_images_and_addresses_still_pass_the_check() {
    let mut s = spec();
    s.hostname = "mars-2.lab_a".into();
    s.manager_address = "fd00::10".into();
    s.helper_image = "higara:5000/depot/helper:1.2@sha256:abc".into();
    s.label = "depot.enabled=true".into();
    s.reserve.memory = "512MiB".into();
    let shell = world(World::default());
    if let Err(failure) = join(&shell, &s).await {
        assert_ne!(failure.step, "input");
    }
    assert!(!shell.log().is_empty());
}

#[tokio::test]
async fn issue_798_the_guard_is_created_detached_and_one_that_cannot_start_fails_with_the_tasks_error(
) {
    for image in [None, Some("registry:5000/depot-guard@sha256:abc")] {
        let mut spec = spec();
        spec.guard_image = image.map(str::to_owned);
        let inner = world(World {
            running_after: 99,
            ..World::default()
        });
        let shell = Script::new(move |host, command, input| {
            if host == "higara" && command.contains("{{.Error}}") {
                Ok("Rejected 1 second ago \"failed to resolve reference: not found\"\n".to_owned())
            } else {
                (inner.answer)(host, command, input)
            }
        });
        let failure = join(&shell, &spec).await.unwrap_err();
        assert_eq!(failure.step, "guard running", "{image:?}");
        assert!(
            failure.why.contains("failed to resolve reference"),
            "{image:?}: {}",
            failure.why
        );
        assert!(
            shell
                .commands()
                .iter()
                .any(|c| c.contains("docker service update --detach")),
            "{image:?}: {:?}",
            shell.commands()
        );
        assert!(
            shell
                .commands()
                .iter()
                .any(|c| c.contains("docker service create --detach --name depot-guard-mars")),
            "{image:?}: {:?}",
            shell.commands()
        );
    }
}

#[tokio::test]
async fn issue_798_a_proof_passenger_that_cannot_start_is_waited_for_a_few_times_cleaned_up_and_shows_the_tasks_error(
) {
    for (answer, shown) in [
        (
            "Rejected 1 second ago \"failed to resolve reference: not found\"\n",
            "failed to resolve reference",
        ),
        (
            "Pending 3 seconds ago \"no suitable node (insufficient resources on 1 node)\"\n",
            "no suitable node",
        ),
    ] {
        let inner = world(World::default());
        let shell = Script::new(move |host, command, input| {
            if host == "higara"
                && command.contains("depot-proof-mars")
                && command.contains("service ps")
            {
                Ok(answer.to_owned())
            } else {
                (inner.answer)(host, command, input)
            }
        });
        let failure = join(&shell, &spec()).await.unwrap_err();
        assert_eq!(failure.step, "proof passenger", "{shown}");
        assert!(failure.why.contains(shown), "{shown}: {}", failure.why);
        assert!(
            shell.ran("higara", "docker service rm depot-proof-mars"),
            "{shown}"
        );
        assert!(!shell.ran("higara", "--label-add"), "{shown}");
        assert!(
            shell
                .commands()
                .iter()
                .any(|c| c.contains("service create --detach --name depot-proof-mars")),
            "{shown}: {:?}",
            shell.commands()
        );
    }
}

#[tokio::test]
async fn issue_798_a_proof_job_that_fails_and_is_restarted_stops_the_join_with_its_exit_code_and_output(
) {
    let inner = world(World::default());
    let shell = Script::new(move |host, command, input| {
        if host == "higara"
            && command.contains("depot-proof-mars")
            && command.contains("service ps")
        {
            Ok(
                "Ready 1 second ago \nFailed 3 seconds ago \"task: non-zero exit (3)\"\n"
                    .to_owned(),
            )
        } else if host == "higara" && command.contains("service logs depot-proof-mars") {
            Ok("proof says no\n".to_owned())
        } else {
            (inner.answer)(host, command, input)
        }
    });
    let failure = join(&shell, &spec()).await.unwrap_err();
    assert_eq!(failure.step, "proof passenger");
    assert!(failure.why.contains("non-zero exit (3)"), "{}", failure.why);
    assert!(failure.why.contains("proof says no"), "{}", failure.why);
    let logs = shell
        .commands()
        .into_iter()
        .find(|c| c.contains("service logs depot-proof-mars"))
        .unwrap();
    assert!(logs.contains("timeout 10 docker service logs"), "{logs}");
    assert!(logs.contains("sleep 10"), "{logs}");
    let polls = shell
        .commands()
        .iter()
        .filter(|c| c.contains("service ps depot-proof-mars"))
        .count();
    assert_eq!(polls, 1);
    assert!(shell.ran("higara", "docker service rm depot-proof-mars"));
}
