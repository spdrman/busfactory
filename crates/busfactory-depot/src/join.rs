use std::time::Duration;

use busfactory_depot_core::defaults::Reserve;
use busfactory_depot_core::probe::{HostShell, HostSpec};

use crate::bootstrap::StepFailure;

const SWARM_PORT: u16 = 2377;

pub struct JoinSpec {
    pub manager: HostSpec,
    pub manager_address: String,
    pub bus: HostSpec,
    pub hostname: String,
    pub reserve: Reserve,
    pub label: String,
    pub helper_image: String,
    pub guard_image: Option<String>,
    pub wait_tries: u32,
    pub wait_delay_ms: u64,
}

struct Progress<'a> {
    shell: &'a dyn HostShell,
    done: Vec<String>,
}

impl Progress<'_> {
    fn fail(&self, step: &str, why: String) -> StepFailure {
        StepFailure {
            step: step.to_owned(),
            done: self.done.clone(),
            why,
        }
    }

    async fn ask(
        &self,
        step: &str,
        host: &HostSpec,
        command: &str,
        input: Option<&str>,
    ) -> Result<String, StepFailure> {
        let answer = match input {
            Some(text) => self.shell.run_with_input(host, command, text).await,
            None => self.shell.run(host, command).await,
        };
        answer.map_err(|why| self.fail(step, why))
    }

    fn passed(&mut self, step: &str) {
        self.done.push(step.to_owned());
    }
}

pub(crate) fn plain(field: &str, text: &str, extra: &str) -> Result<(), String> {
    let fine = !text.is_empty()
        && text.len() <= 253
        && !text.starts_with('-')
        && text
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || "._-".contains(c) || extra.contains(c));
    if fine {
        Ok(())
    } else {
        let shown: String = text.chars().take(40).collect();
        Err(format!(
            "{field} {shown:?} is not a plain value, so it is not put into a command"
        ))
    }
}

struct Member {
    id: String,
    hostname: String,
    status: String,
}

fn members(listing: &str) -> Vec<Member> {
    listing
        .lines()
        .filter_map(|line| {
            let mut words = line.split_whitespace();
            Some(Member {
                id: words.next()?.to_owned(),
                hostname: words.next()?.to_owned(),
                status: words.next()?.to_owned(),
            })
        })
        .collect()
}

const LIST_BUSES: &str = "docker node ls --format '{{.ID}} {{.Hostname}} {{.Status}}'";

pub async fn join(shell: &dyn HostShell, spec: &JoinSpec) -> Result<Vec<String>, StepFailure> {
    let mut run = Progress {
        shell,
        done: Vec::new(),
    };
    let (manager, bus, name) = (&spec.manager, &spec.bus, &spec.hostname);
    for (field, value, extra) in [
        ("hostname", name.as_str(), ""),
        ("manager address", spec.manager_address.as_str(), ":"),
        ("label", spec.label.as_str(), "="),
        ("helper image", spec.helper_image.as_str(), "/:@"),
        ("reserve memory", spec.reserve.memory.as_str(), ""),
    ] {
        plain(field, value, extra).map_err(|why| run.fail("input", why))?;
    }

    if let Some(image) = &spec.guard_image {
        plain("guard image", image, "/:@").map_err(|why| run.fail("input", why))?;
    }

    let state = run
        .ask(
            "state",
            bus,
            "docker info --format '{{.Swarm.LocalNodeState}}'",
            None,
        )
        .await?;
    let member = match state.trim() {
        "active" => true,
        "inactive" => false,
        other => return Err(run.fail("state", format!("the swarm state of {name} is {other:.40}"))),
    };
    run.passed("state");

    let listing = run.ask("stale", manager, LIST_BUSES, None).await?;
    let same_name: Vec<Member> = members(&listing)
        .into_iter()
        .filter(|m| &m.hostname == name)
        .collect();
    if !member && same_name.iter().any(|m| m.status != "Down") {
        return Err(run.fail(
            "stale",
            format!("the swarm already lists a bus named {name} that is not Down, but the bus says it is not a member"),
        ));
    }
    for stale in same_name.iter().filter(|m| m.status == "Down") {
        plain("bus id", &stale.id, "").map_err(|why| run.fail("stale", why))?;
        run.ask(
            "stale",
            manager,
            &format!("docker node rm {}", stale.id),
            None,
        )
        .await?;
    }
    run.passed("stale");

    if !member {
        let token = run
            .ask("token", manager, "docker swarm join-token -q worker", None)
            .await?;
        run.passed("token");
        let command = format!(
            "sh -c 'read -r T; docker swarm join --token \"$T\" {}:{SWARM_PORT}'",
            spec.manager_address
        );
        run.ask("join", bus, &command, Some(&format!("{}\n", token.trim())))
            .await?;
        run.passed("join");
    }

    let Reserve { cpus, memory } = &spec.reserve;
    let guard = format!("depot-guard-{name}");
    let seat_reservation = format!("--reserve-cpu {cpus} --reserve-memory {memory}");
    let guard_command = match &spec.guard_image {
        Some(image) => format!(
            "{} || docker service create --detach --name {guard} --label depot.guard=true --constraint node.hostname=={name} {seat_reservation} --env BUS_ID={{{{.Node.ID}}}} --env DEPOT_CONFIG=/etc/depot/config.toml --secret source=depot-guard-token,target=depot-guard-token --config source=depot-guard-config,target=/etc/depot/config.toml --config source=depot-ca,target=/etc/depot/ca.pem {image} sh -c 'busfactory depot probe --bus \"$BUS_ID\"'",
            crate::guard::update_command(&guard, &seat_reservation, image, true, None)
        ),
        None => format!(
            "docker service update --detach {seat_reservation} {guard} >/dev/null 2>&1 || docker service create --detach --name {guard} --label depot.guard=true --constraint node.hostname=={name} {seat_reservation} {} sleep infinity",
            spec.helper_image
        ),
    };
    run.ask("guard", manager, &guard_command, None).await?;
    run.passed("guard");

    let delay = Duration::from_millis(spec.wait_delay_ms);
    let mut running = false;
    for _ in 0..spec.wait_tries {
        let state = run
            .ask(
                "guard running",
                manager,
                &format!("docker service ps {guard} --filter desired-state=running --format '{{{{.CurrentState}}}}'"),
                None,
            )
            .await?;
        if state.trim_start().starts_with("Running") {
            running = true;
            break;
        }
        tokio::time::sleep(delay).await;
    }
    if !running {
        let errors = shell
            .run(
                manager,
                &format!("docker service ps {guard} --no-trunc --format '{{{{.CurrentState}}}} {{{{.Error}}}}' | head -n 3"),
            )
            .await
            .unwrap_or_default();
        return Err(run.fail(
            "guard running",
            format!(
                "{guard} is not running after {} tries: {}",
                spec.wait_tries,
                errors.trim()
            ),
        ));
    }
    run.passed("guard running");

    let proof = format!("depot-proof-{name}");
    let proved = async {
        run.ask(
            "proof passenger",
            manager,
            &format!(
                "docker service create --detach --name {proof} --mode replicated-job --constraint node.hostname=={name} {} true",
                spec.helper_image
            ),
            None,
        )
        .await?;
        let mut last = String::new();
        for _ in 0..spec.wait_tries {
            last = run
                .ask(
                    "proof passenger",
                    manager,
                    &format!("docker service ps {proof} --no-trunc --format '{{{{.CurrentState}}}} {{{{.Error}}}}' | head -n 3"),
                    None,
                )
                .await?;
            if last.lines().next().is_some_and(|newest| newest.starts_with("Complete")) {
                return Ok(());
            }
            if last
                .lines()
                .any(|task| task.starts_with("Failed") || task.starts_with("Rejected"))
            {
                break;
            }
            tokio::time::sleep(delay).await;
        }
        let output = shell
            .run(
                manager,
                &format!("if command -v timeout >/dev/null 2>&1; then timeout 10 docker service logs {proof} --tail 5 2>&1; else docker service logs {proof} --tail 5 >/tmp/{proof}.logs 2>&1 & p=$!; (sleep 10; kill $p 2>/dev/null) & k=$!; wait $p; kill $k 2>/dev/null; cat /tmp/{proof}.logs; rm -f /tmp/{proof}.logs; fi"),
            )
            .await
            .unwrap_or_default();
        Err(run.fail(
            "proof passenger",
            format!(
                "{proof} did not complete: {} (output: {})",
                last.trim(),
                output.trim()
            ),
        ))
    }
    .await;
    let _ = shell
        .run(manager, &format!("docker service rm {proof}"))
        .await;
    proved?;
    run.passed("proof passenger");

    let mut id = None;
    for _ in 0..spec.wait_tries {
        let listing = run.ask("label", manager, LIST_BUSES, None).await?;
        id = members(&listing)
            .into_iter()
            .find(|m| &m.hostname == name && m.status == "Ready")
            .map(|m| m.id);
        if id.is_some() {
            break;
        }
        tokio::time::sleep(delay).await;
    }
    let Some(id) = id else {
        return Err(run.fail("label", format!("{name} is not a Ready bus of the swarm")));
    };
    plain("bus id", &id, "").map_err(|why| run.fail("label", why))?;
    run.ask(
        "label",
        manager,
        &format!("docker node update --label-add {} {id}", spec.label),
        None,
    )
    .await?;
    run.passed("label");
    Ok(run.done)
}
