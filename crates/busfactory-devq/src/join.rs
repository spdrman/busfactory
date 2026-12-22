use std::time::Duration;

use busfactory_devq_core::defaults::Reserve;
use busfactory_devq_core::probe::{HostShell, HostSpec};

use crate::bootstrap::StepFailure;

const SWARM_PORT: u16 = 2377;

pub struct JoinSpec {
    pub manager: HostSpec,
    pub manager_address: String,
    pub node: HostSpec,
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

const LIST_NODES: &str = "docker node ls --format '{{.ID}} {{.Hostname}} {{.Status}}'";

pub async fn join(shell: &dyn HostShell, spec: &JoinSpec) -> Result<Vec<String>, StepFailure> {
    let mut run = Progress {
        shell,
        done: Vec::new(),
    };
    let (manager, node, name) = (&spec.manager, &spec.node, &spec.hostname);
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
            node,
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

    let listing = run.ask("stale", manager, LIST_NODES, None).await?;
    let same_name: Vec<Member> = members(&listing)
        .into_iter()
        .filter(|m| &m.hostname == name)
        .collect();
    if !member && same_name.iter().any(|m| m.status != "Down") {
        return Err(run.fail(
            "stale",
            format!("the swarm already lists a node named {name} that is not Down, but the node says it is not a member"),
        ));
    }
    for stale in same_name.iter().filter(|m| m.status == "Down") {
        plain("node id", &stale.id, "").map_err(|why| run.fail("stale", why))?;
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
        run.ask("join", node, &command, Some(&format!("{}\n", token.trim())))
            .await?;
        run.passed("join");
    }

    let Reserve { cpus, memory } = &spec.reserve;
    let guard = format!("devq-guard-{name}");
    let reservation = format!("--reserve-cpu {cpus} --reserve-memory {memory}");
    let guard_command = match &spec.guard_image {
        Some(image) => format!(
            "docker service update --secret-rm devq-guard-token {guard} >/dev/null 2>&1; docker service update --config-rm devq-guard-config {guard} >/dev/null 2>&1; docker service update --config-rm devq-ca {guard} >/dev/null 2>&1; docker service update {reservation} --image {image} --args \"sh -c 'busfactory --devq probe --node \\\"\\$NODE_ID\\\"'\" --env-add NODE_ID={{{{.Node.ID}}}} --env-add DEVQ_CONFIG=/etc/devq/config.toml --secret-add source=devq-guard-token,target=devq-guard-token --config-add source=devq-guard-config,target=/etc/devq/config.toml --config-add source=devq-ca,target=/etc/devq/ca.pem {guard} >/dev/null 2>&1 || docker service create --name {guard} --label devq.guard=true --constraint node.hostname=={name} {reservation} --env NODE_ID={{{{.Node.ID}}}} --env DEVQ_CONFIG=/etc/devq/config.toml --secret source=devq-guard-token,target=devq-guard-token --config source=devq-guard-config,target=/etc/devq/config.toml --config source=devq-ca,target=/etc/devq/ca.pem {image} sh -c 'busfactory --devq probe --node \"$NODE_ID\"'"
        ),
        None => format!(
            "docker service update {reservation} {guard} >/dev/null 2>&1 || docker service create --name {guard} --label devq.guard=true --constraint node.hostname=={name} {reservation} {} sleep infinity",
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
        return Err(run.fail(
            "guard running",
            format!("{guard} is not running after {} tries", spec.wait_tries),
        ));
    }
    run.passed("guard running");

    let proof = format!("devq-proof-{name}");
    let proved = run
        .ask(
            "proof job",
            manager,
            &format!(
                "docker service create --name {proof} --mode replicated-job --constraint node.hostname=={name} --detach=false {} true",
                spec.helper_image
            ),
            None,
        )
        .await;
    let _ = shell
        .run(manager, &format!("docker service rm {proof}"))
        .await;
    proved?;
    run.passed("proof job");

    let mut id = None;
    for _ in 0..spec.wait_tries {
        let listing = run.ask("label", manager, LIST_NODES, None).await?;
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
        return Err(run.fail("label", format!("{name} is not a Ready node of the swarm")));
    };
    plain("node id", &id, "").map_err(|why| run.fail("label", why))?;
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
