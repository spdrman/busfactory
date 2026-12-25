use std::time::Duration;

use busfactory_depot_core::probe::{HostShell, HostSpec};

use crate::bootstrap::StepFailure;

pub fn plain_host(name: &str) -> bool {
    !name.is_empty()
        && name.len() <= 253
        && name
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '_' | '-'))
}

const OWNER_LABEL: &str = "depot.paused_by";

pub struct BenchSpec {
    pub manager: HostSpec,
    pub hostname: String,
    pub passenger: String,
    pub wait_tries: u32,
    pub wait_delay_ms: u64,
}

struct Seen {
    id: String,
    availability: String,
    owner: String,
}

fn failure(step: &str, done: &[String], why: String) -> StepFailure {
    StepFailure {
        step: step.to_owned(),
        done: done.to_vec(),
        why,
    }
}

fn passenger_is_label_safe(passenger: &str) -> bool {
    !passenger.is_empty()
        && passenger.len() <= 63
        && passenger
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '_' | '-'))
}

async fn inspect(
    shell: &dyn HostShell,
    spec: &BenchSpec,
    done: &[String],
) -> Result<Seen, StepFailure> {
    if !plain_host(&spec.hostname) {
        return Err(failure(
            "hostname",
            done,
            "a bus name is letters, digits, dot, dash and underscore".into(),
        ));
    }
    let command = format!(
        "docker node inspect {} --format '{{{{.ID}}}} {{{{.Spec.Availability}}}} {{{{index .Spec.Labels \"{OWNER_LABEL}\"}}}}'",
        spec.hostname
    );
    let answer = shell
        .run(&spec.manager, &command)
        .await
        .map_err(|why| failure("inspect", done, why))?;
    let mut words = answer.split_whitespace();
    match (words.next(), words.next()) {
        (Some(id), Some(availability)) => Ok(Seen {
            id: id.to_owned(),
            availability: availability.to_owned(),
            owner: words.next().unwrap_or_default().to_owned(),
        }),
        _ => Err(failure(
            "inspect",
            done,
            format!("no bus named {} answered", spec.hostname),
        )),
    }
}

async fn fleet_tasks(shell: &dyn HostShell, spec: &BenchSpec) -> Result<usize, String> {
    let command = format!(
        "docker node ps {} --filter desired-state=running --format '{{{{.Name}}}}'",
        spec.hostname
    );
    let answer = shell.run(&spec.manager, &command).await?;
    Ok(answer
        .lines()
        .map(str::trim)
        .filter(|name| name.starts_with("depot-") && !name.starts_with("depot-guard-"))
        .count())
}

async fn release(shell: &dyn HostShell, spec: &BenchSpec, id: &str) -> Result<String, String> {
    shell
        .run(
            &spec.manager,
            &format!("docker node update --availability active --label-rm {OWNER_LABEL} {id}"),
        )
        .await
}

pub async fn pause(shell: &dyn HostShell, spec: &BenchSpec) -> Result<Vec<String>, StepFailure> {
    let mut done = Vec::new();
    if !passenger_is_label_safe(&spec.passenger) {
        return Err(failure(
            "passenger",
            &done,
            "a passenger name is letters, digits, dot, dash and underscore".into(),
        ));
    }
    let seen = inspect(shell, spec, &done).await?;
    if !seen.owner.is_empty() && seen.owner != spec.passenger {
        return Err(failure(
            "inspect",
            &done,
            format!("{} is already paused by {}", spec.hostname, seen.owner),
        ));
    }
    if seen.owner.is_empty() && seen.availability != "active" {
        return Err(failure(
            "inspect",
            &done,
            format!(
                "{} is {} and was not paused by a benchmark, so it is left alone",
                spec.hostname, seen.availability
            ),
        ));
    }
    done.push("inspect".into());

    shell
        .run(
            &spec.manager,
            &format!(
                "docker node update --availability pause --label-add {OWNER_LABEL}={} {}",
                spec.passenger, seen.id
            ),
        )
        .await
        .map_err(|why| failure("pause", &done, why))?;
    done.push("pause".into());

    for _ in 0..spec.wait_tries {
        match fleet_tasks(shell, spec).await {
            Ok(0) => {
                done.push("drained".into());
                return Ok(done);
            }
            Ok(_) => tokio::time::sleep(Duration::from_millis(spec.wait_delay_ms)).await,
            Err(why) => {
                let _ = release(shell, spec, &seen.id).await;
                return Err(failure("drained", &done, why));
            }
        }
    }
    let _ = release(shell, spec, &seen.id).await;
    Err(failure(
        "drained",
        &done,
        format!(
            "fleet containers were still running on {} after {} tries",
            spec.hostname, spec.wait_tries
        ),
    ))
}

pub async fn resume(shell: &dyn HostShell, spec: &BenchSpec) -> Result<Vec<String>, StepFailure> {
    let mut done = Vec::new();
    let seen = inspect(shell, spec, &done).await?;
    done.push("inspect".into());
    if seen.owner != spec.passenger {
        done.push("not ours".into());
        return Ok(done);
    }
    release(shell, spec, &seen.id)
        .await
        .map_err(|why| failure("resume", &done, why))?;
    done.push("resume".into());
    Ok(done)
}

pub fn hook_script(manager_ssh: &str, hostname: &str) -> Result<String, String> {
    if !plain_host(hostname) {
        return Err("a bus name is letters, digits, dot, dash and underscore".into());
    }
    if manager_ssh.is_empty() || manager_ssh.starts_with('-') {
        return Err("the manager needs an ssh target that does not start with a dash".into());
    }
    let manager_ssh = crate::backup::sh_quote(manager_ssh);
    Ok(format!(
        r#"#!/bin/sh
set -eu
manager={manager_ssh}
phase="${{1:-}}"
passenger="${{2:-}}"
case "$phase" in pause|resume) ;; *) echo "usage: $0 pause|resume PASSENGER" >&2; exit 64;; esac
case "$passenger" in ""|*[!A-Za-z0-9._-]*) echo "bad passenger name" >&2; exit 64;; esac
id_owner=$(ssh -- "$manager" "docker node inspect {hostname} --format '{{{{.ID}}}} {{{{.Spec.Availability}}}} {{{{index .Spec.Labels \"{OWNER_LABEL}\"}}}}'") || {{ echo "could not ask the manager" >&2; exit 75; }}
[ -n "$id_owner" ] || {{ echo "the manager did not know {hostname}" >&2; exit 75; }}
set -- $id_owner
id="$1"; availability="$2"; owner="${{3:-}}"
if [ "$phase" = resume ]; then
  [ "$owner" = "$passenger" ] || exit 0
  ssh -- "$manager" "docker node update --availability active --label-rm {OWNER_LABEL} $id"
  exit 0
fi
if [ -n "$owner" ] && [ "$owner" != "$passenger" ]; then echo "paused by $owner" >&2; exit 75; fi
if [ -z "$owner" ] && [ "$availability" != active ]; then echo "{hostname} is $availability, left alone" >&2; exit 75; fi
ssh -- "$manager" "docker node update --availability pause --label-add {OWNER_LABEL}=$passenger $id" || exit 75
tries=0
while [ "$tries" -lt 720 ]; do
  listing=$(ssh -- "$manager" "docker node ps {hostname} --filter desired-state=running --format '{{{{.Name}}}}'") || {{
    ssh -- "$manager" "docker node update --availability active --label-rm {OWNER_LABEL} $id" || true
    echo "could not tell what runs on {hostname}, so the benchmark does not start" >&2
    exit 75
  }}
  busy=$(printf '%s\n' "$listing" | grep '^depot-' | grep -vc '^depot-guard-' || true)
  [ "$busy" = 0 ] && exit 0
  tries=$((tries + 1))
  sleep 5
done
ssh -- "$manager" "docker node update --availability active --label-rm {OWNER_LABEL} $id" || true
echo "fleet containers still running on {hostname}" >&2
exit 75
"#
    ))
}
