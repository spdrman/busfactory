
use std::collections::BTreeMap;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::time::Duration;

use busfactory_devq_core::api::{
    ListQuery, LogPage, SubmitResponse, WaitManyResponse, WaitResponse, WorkersResponse,
    MAX_LOG_PAGE_BYTES,
    MAX_WAIT_MS,
};
use busfactory_devq_core::client::DevqClient;
use busfactory_devq_core::config::{
    discover, parse_duration_seconds, unknown_image_alias, DevqConfig, JobSpec,
};
use busfactory_devq_core::outcome::exit;
use busfactory_devq_core::report::LogStream;
use busfactory_devq_core::request::{is_env_name, MAX_EXTRA_SNAPSHOTS};
use busfactory_devq_core::resources::{format_bytes, format_memory, parse_bytes};
use busfactory_devq_core::snapshot::{pack, PackOptions, SnapshotLimits};
use busfactory_devq_core::io_attribution::IoTop;
use busfactory_devq_core::worker::{DiskInfo, LoadReport, NodeLoad};
use busfactory_devq_core::GpuProbe;
use busfactory_devq_core::{
    Arch, ArtifactPattern, Blocker, DevqError, ErrorCode, JobId, JobState, JobStatus, Placement,
    Platform, ResourceRequest,
};
use serde::Serialize;

use crate::cli::{Action, ArtifactsAction, JobArgs, PlatformChoice};
use crate::client::{download_artifact, HttpClient};
use crate::register;

const RECONNECT: Duration = Duration::from_secs(60);
const INTERRUPTED: u8 = 130;

fn say(line: &str) {
    let _ = writeln!(std::io::stdout(), "{line}");
}

fn say_json(body: &impl Serialize) {
    say(&serde_json::to_string(body).unwrap_or_default());
}

fn plain(text: &str) -> String {
    text.chars()
        .map(|c| if c.is_control() { ' ' } else { c })
        .collect()
}

fn failed(error: &DevqError, json: bool) -> u8 {
    if json {
        eprintln!("{}", serde_json::to_string(error).unwrap_or_default());
    } else {
        eprintln!("devq: {} [{}]", plain(&error.message), error.code.as_str());
    }
    match error.code {
        ErrorCode::CoordinatorUnavailable
        | ErrorCode::Unauthenticated
        | ErrorCode::PermissionDenied => exit::TRANSPORT,
        ErrorCode::ManagerUnavailable | ErrorCode::BackendError | ErrorCode::Internal => {
            exit::INFRASTRUCTURE
        }
        ErrorCode::Unschedulable => exit::UNSCHEDULABLE,
        ErrorCode::NotImplemented => exit::NOT_BUILT,
        _ => exit::VALIDATION,
    }
}

pub async fn run_with(
    action: Action,
    config: &DevqConfig,
    client: &dyn DevqClient,
    json: bool,
    sessions: &Path,
) -> u8 {
    act(action, config, client, json, sessions)
        .await
        .unwrap_or_else(|e| failed(&e, json))
}

pub fn audit_floor_ms(since: &str, now_ms: u64) -> Result<u64, DevqError> {
    let seconds = busfactory_devq_core::config::parse_duration_seconds(since)?;
    Ok(now_ms.saturating_sub(seconds.saturating_mul(1000)))
}

pub fn audit_line(entry: &crate::audit::Entry) -> String {
    format!(
        "{}  {}  {}  {}  {}",
        crate::audit::utc(entry.at_ms),
        plain(&entry.actor),
        plain(&entry.kind),
        plain(&entry.subject),
        plain(&entry.detail.to_string())
    )
}

fn show_audit(since: &str, config_path: Option<&Path>, coordinator: Option<&str>, json: bool) -> u8 {
    let done = DevqConfig::load(discover(config_path).as_deref())
        .and_then(|config| match coordinator {
            Some(name) => config.select(name),
            None => Ok(config),
        })
        .and_then(|config| {
            let runtime = tokio::runtime::Builder::new_current_thread()
                .enable_all()
                .build()
                .map_err(|e| DevqError::new(ErrorCode::Internal, e.to_string()))?;
            runtime.block_on(async {
                let now = std::time::SystemTime::now()
                    .duration_since(std::time::UNIX_EPOCH)
                    .map_or(0, |d| d.as_millis() as u64);
                HttpClient::connect_following(&config)
                    .await?
                    .audit(audit_floor_ms(since, now)?)
                    .await
            })
        });
    match done {
        Ok(entries) => {
            if json {
                say_json(&entries);
            } else {
                for entry in &entries {
                    say(&audit_line(entry));
                }
            }
            0
        }
        Err(e) => failed(&e, json),
    }
}

fn change_node(name: &str, standing: crate::roster::Standing, why: &str, config_path: Option<&Path>, json: bool) -> u8 {
    use crate::roster::Standing;
    let path = discover(config_path);
    let done = DevqConfig::load(path.as_deref()).and_then(|config| {
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .map_err(|e| DevqError::new(ErrorCode::Internal, e.to_string()))?;
        let change = crate::roster::NodeChange { standing, why: why.to_owned() };
        runtime.block_on(async { HttpClient::connect_following(&config).await?.set_node(name, &change).await })?;
        match (&path, standing) {
            (Some(file), Standing::Out) => crate::nodes::remove_from_config(file, name),
            _ => Ok(false),
        }
    });
    match done {
        Ok(listed) => {
            let said = match standing {
                Standing::In => format!("{name} is in the pool: its label is on and the roster says in"),
                Standing::Maintenance => format!(
                    "{name} is in maintenance: its label is off and the roster keeps it; busfactory --devq node add {name} brings it back"
                ),
                Standing::Out => format!(
                    "{name} is out of the pool: its label is gone{}",
                    if listed { " and it is no longer in pool.expected_workers" } else { "" }
                ),
            };
            if json {
                say_json(&serde_json::json!({ "node": name, "standing": standing, "why": why, "dropped_from_expected": listed }));
            } else {
                say(&said);
            }
            0
        }
        Err(e) => failed(&e, json),
    }
}

fn guard_update(node: &str, flag: Option<&str>, gpu: Option<(&str, u32)>, config_path: Option<&Path>, coordinator: Option<&str>, json: bool) -> u8 {
    let path = discover(config_path);
    let done = DevqConfig::load(path.as_deref()).and_then(|config| {
        let invalid = |message: String| DevqError::new(ErrorCode::InvalidArgument, message);
        let setup = path.as_deref().and_then(Path::parent).map(|dir| dir.join("setup.toml")).filter(|file| file.exists());
        let settings = match &setup {
            Some(file) => Some(
                std::fs::read_to_string(file)
                    .map_err(|e| invalid(format!("cannot read {}: {e}", file.display())))
                    .and_then(|text| crate::setup_config::SetupSettings::parse(&text).map_err(|e| invalid(format!("{}: {e}", file.display()))))?,
            ),
            None => None,
        };
        let config = match coordinator {
            Some(name) => config.select(name)?,
            None => config,
        };
        let workers = match flag {
            Some(_) => Vec::new(),
            None => {
                let runtime = tokio::runtime::Builder::new_current_thread()
                    .enable_all()
                    .build()
                    .map_err(|e| DevqError::new(ErrorCode::Internal, e.to_string()))?;
                runtime.block_on(async { Ok::<_, DevqError>(HttpClient::connect_following(&config).await?.workers().await?.workers) })?
            }
        };
        let listed: Vec<String> = std::process::Command::new("docker")
            .args(["service", "ls", "--format", "{{.Name}}"])
            .output()
            .map(|out| String::from_utf8_lossy(&out.stdout).lines().map(str::to_owned).collect())
            .unwrap_or_default();
        let (guard_node, arch) = crate::guard::target(node, &workers, &listed);
        let empty = BTreeMap::new();
        let (images, single) = settings.as_ref().map_or((&empty, None), |s| (&s.guard_images, s.guard_image.as_deref()));
        let image = crate::guard::choose_image(flag, images, single, arch).map_err(invalid)?;
        let command = crate::guard::update_node(&guard_node, &image, gpu).map_err(invalid)?;
        let wanted = format!("devq-guard-{guard_node}");
        let service = listed.iter().find(|name| name.eq_ignore_ascii_case(&wanted)).cloned();
        let status = std::process::Command::new("sh")
            .args(["-c", &command])
            .status()
            .map_err(|e| DevqError::new(ErrorCode::Internal, format!("cannot run docker: {e}")))?;
        match (status.success(), service) {
            (true, Some(service)) => Ok((image, service)),
            (true, None) => Ok((image, wanted)),
            (false, Some(service)) => Err(DevqError::new(ErrorCode::Internal, format!("docker service update {service} exited with {status}; run this on the manager"))),
            (false, None) => Err(DevqError::new(ErrorCode::Internal, format!("the swarm has no guard service for {node} ({wanted} in any letter case); run this on the manager, and use join once if the guard does not exist yet"))),
        }
    });
    match done {
        Ok((image, service)) => {
            if json {
                say_json(&serde_json::json!({ "node": node, "service": service, "image": image }));
            } else {
                say(&format!("{service} now runs {image}; busfactory --devq workers shows its load column once it reports"));
            }
            0
        }
        Err(e) => failed(&e, json),
    }
}

fn change_role(name: &str, role: busfactory_devq_core::config::Role, why: &str, lease: Option<&str>, config_path: Option<&Path>, json: bool) -> u8 {
    let done = DevqConfig::load(discover(config_path).as_deref()).and_then(|config| {
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .map_err(|e| DevqError::new(ErrorCode::Internal, e.to_string()))?;
        let change = crate::roster::RoleChange { role, why: why.to_owned() };
        let for_seconds = lease.map(busfactory_devq_core::config::parse_duration_seconds).transpose()?;
        runtime.block_on(async {
            let client = HttpClient::connect_following(&config).await?;
            match for_seconds {
                Some(for_seconds) => client.lease_role(name, &crate::role_lease::RoleLeaseChange { role, why: why.to_owned(), for_seconds }).await,
                None => client.set_role(name, &change).await,
            }
        })
    });
    match done {
        Ok(()) => {
            if json {
                say_json(&serde_json::json!({ "node": name, "role": role, "why": why }));
            } else {
                let role_name = serde_json::to_value(role).ok().and_then(|v| v.as_str().map(str::to_owned)).unwrap_or_default();
                match lease {
                    Some(lease) => say(&format!("{name} is a {role_name} node for {lease}, then it goes back to the role it had")),
                    None => say(&format!("{name} is now a {role_name} node in the roster")),
                }
            }
            0
        }
        Err(e) => failed(&e, json),
    }
}

pub fn run(action: Action, config: Option<&Path>, coordinator: Option<&str>, json: bool) -> u8 {
    if let Action::Guard(crate::cli::GuardAction::Update { node, image, gpu_image, gpu_expect }) = &action {
        return guard_update(node, image.as_deref(), gpu_image.as_deref().map(|g| (g, *gpu_expect)), config, coordinator, json);
    }
    if let Action::Node(node) = &action {
        use crate::cli::NodeAction;
        use crate::roster::Standing;
        let (name, standing, why) = match node {
            NodeAction::Role { name, role, why, lease } => return change_role(name, *role, why, lease.as_deref(), config, json),
            NodeAction::Add { name, why } => (name, Standing::In, why),
            NodeAction::Maintain { name, why } => (name, Standing::Maintenance, why),
            NodeAction::Remove { name, why } => (name, Standing::Out, why),
        };
        return change_node(name, standing, why, config, json);
    }
    if let Action::Audit { since } = &action {
        return show_audit(since, config, coordinator, json);
    }
    let outcome = DevqConfig::load(discover(config).as_deref())
        .and_then(|config| match coordinator {
            Some(name) => config.select(name),
            None => Ok(config),
        })
        .and_then(|config| {
            let runtime = tokio::runtime::Builder::new_current_thread()
                .enable_all()
                .build()
                .map_err(|e| DevqError::new(ErrorCode::Internal, e.to_string()))?;
            runtime.block_on(async {
                let client = HttpClient::connect_following(&config).await?;
                if let Action::Probe {
                    node,
                    interval,
                    once,
                    gpu_image,
                    gpu_expect,
                } = &action
                {
                    let cards = gpu_image
                        .as_ref()
                        .map(|image| crate::gpu_probe::DockerCards {
                            image: image.clone(),
                        });
                    let gpu = cards
                        .as_ref()
                        .map(|c| (c as &dyn crate::gpu_probe::CardQuery, *gpu_expect));
                    return probe(&client, node, Path::new("/proc"), *interval, *once, gpu).await;
                }
                if let Action::Restart { reason } = &action {
                    return crate::restart::restart(&client, reason).await;
                }
                act(
                    action,
                    &config,
                    &client,
                    json,
                    &busfactory_control::default_runtime_dir(),
                )
                .await
            })
        });
    outcome.unwrap_or_else(|e| failed(&e, json))
}

async fn act(
    action: Action,
    config: &DevqConfig,
    client: &dyn DevqClient,
    json: bool,
    sessions: &Path,
) -> Result<u8, DevqError> {
    match action {
        Action::Reload | Action::Restart { .. } => unreachable!("handled before a client is built"),
        Action::Run {
            job,
            cancel_on_interrupt,
        } => return run_job(job, cancel_on_interrupt, config, client, json, sessions).await,
        Action::Submit(job) => {
            let pending = match register::before(&job, sessions) {
                Ok(pending) => pending,
                Err(code) => return Ok(code),
            };
            let (reply, workspace) = send(job, config, client).await?;
            let registered = match pending.after(&reply, &workspace) {
                Ok(registered) => registered,
                Err(code) => {
                    if json {
                        say_json(&register::with_registered(&reply, false));
                    } else {
                        say(&reply.job_id.to_string());
                    }
                    return Ok(code);
                }
            };
            if json {
                say_json(&register::with_registered(&reply, registered));
            } else {
                say(&reply.job_id.to_string());
            }
        }
        Action::Logs {
            job,
            follow: forever,
            cursor,
        } => {
            let to = if json { To::Pages } else { To::Streams };
            return tokio::select! {
                biased;
                _ = tokio::signal::ctrl_c() => {
                    eprintln!("devq: detached; job {job} goes on");
                    Ok(INTERRUPTED)
                }
                read = follow(client, job, cursor, forever, to) => read.map(|(next, eof)| {
                    if !eof && !json {
                        eprintln!("devq: more may follow: --cursor {next}");
                    }
                    0
                }),
            };
        }
        Action::Artifacts(ArtifactsAction::List { job }) => {
            let list = client.artifacts(job).await?;
            if json {
                say_json(&list);
            } else {
                say(&format!(
                    "{:<12}  {:>12}  {:<64}  NAME",
                    "ID", "BYTES", "SHA256"
                ));
                for a in &list.artifacts {
                    say(&format!(
                        "{:<12}  {:>12}  {:<64}  {}",
                        plain(&a.id),
                        a.size,
                        plain(&a.sha256),
                        plain(&a.name)
                    ));
                }
            }
        }
        Action::Artifacts(ArtifactsAction::Fetch {
            job,
            output,
            artifacts: wanted,
        }) => {
            let all = client.artifacts(job).await?.artifacts;
            if let Some(id) = wanted.iter().find(|id| all.iter().all(|a| &a.id != *id)) {
                return Err(DevqError::new(
                    ErrorCode::NotFound,
                    format!("job {job} has no artifact {id:?}"),
                ));
            }
            let mut fetched = Vec::new();
            for artifact in all
                .iter()
                .filter(|a| wanted.is_empty() || wanted.contains(&a.id))
            {
                let path = download_artifact(client, job, artifact, &output).await?;
                if !json {
                    say(&plain(&path.display().to_string()));
                }
                fetched.push(serde_json::json!({
                    "id": artifact.id,
                    "name": artifact.name,
                    "size": artifact.size,
                    "sha256": artifact.sha256,
                    "path": path,
                }));
            }
            if json {
                say_json(&serde_json::json!({ "fetched": fetched }));
            } else if fetched.is_empty() {
                eprintln!("devq: job {job} saved no artifacts");
            }
        }
        Action::Retry {
            job,
            acknowledge_unknown,
        } => {
            let reply = client
                .retry(job, acknowledge_unknown)
                .await
                .inspect_err(|e| {
                    if e.code == ErrorCode::RetryNeedsAcknowledge {
                        eprintln!(
                            "devq: check what the earlier attempt did, then add --acknowledge-unknown"
                        );
                    }
                })?;
            if reply.previous_outcome_unknown {
                eprintln!("devq: warning: nobody knows how the earlier attempt ended, so its effects may now happen twice");
            }
            if json {
                say_json(&reply);
            } else {
                say(&format!(
                    "{}  attempt {}",
                    reply.job_id, reply.attempt_number
                ));
            }
        }
        Action::List {
            state,
            project,
            agent,
            limit,
            cursor,
        } => {
            let page = client
                .list(&ListQuery {
                    state,
                    project,
                    agent,
                    cursor,
                    limit,
                })
                .await?;
            if json {
                say_json(&page);
            } else {
                for line in list_lines(&page) {
                    say(&line);
                }
                if let Some(next) = page.next_cursor {
                    eprintln!("devq: more jobs: --cursor {next}");
                }
            }
        }
        Action::Tune { days, reservations: true } => {
            let report = client.reservations(days).await?;
            if json {
                say_json(&report);
            } else {
                for line in report.render() {
                    say(&plain(&line));
                }
            }
        }
        Action::Status { job: None } => {
            let pool = client.pool_status().await?;
            if json {
                say_json(&pool);
            } else {
                say(&plain(&pool.render()));
            }
        }
        Action::Status { job: Some(job) } => {
            let status = client.status(job).await?;
            if json {
                say_json(&status);
            } else {
                describe(&status);
            }
        }
        Action::Wait { jobs, any, timeout, .. } => {
            let limit = timeout
                .as_deref()
                .map(parse_duration_seconds)
                .transpose()?
                .map(Duration::from_secs);
            if let [job] = jobs[..] {
                let waited_out = |waited: WaitResponse| {
                    if json {
                        say_json(&waited);
                    } else {
                        describe(&waited.job);
                    }
                    if !waited.terminal {
                        eprintln!("devq: gave up waiting; job {} goes on", waited.job.id);
                        return exit::WAIT_EXPIRED;
                    }
                    let outcome = waited.job.attempt.outcome.as_ref();
                    outcome.map_or(exit::UNKNOWN, |o| o.exit_code())
                };
                return tokio::select! {
                    biased;
                    _ = tokio::signal::ctrl_c() => {
                        eprintln!("devq: detached; job {job} goes on. Come back with: busfactory --devq wait {job}");
                        Ok(INTERRUPTED)
                    }
                    waited = wait(client, job, limit) => waited.map(waited_out),
                };
            }
            let waited_out = |waited: WaitManyResponse| {
                if json {
                    say_json(&waited);
                } else {
                    for each in &waited.jobs {
                        describe(&each.job);
                    }
                }
                if !waited.done {
                    eprintln!("devq: gave up waiting; the jobs go on");
                    return exit::WAIT_EXPIRED;
                }
                let code = |each: &WaitResponse| {
                    each.job
                        .attempt
                        .outcome
                        .as_ref()
                        .map_or(exit::UNKNOWN, |o| o.exit_code())
                };
                let mut settled = waited.jobs.iter().filter(|each| each.terminal);
                if any {
                    return settled.next().map_or(exit::UNKNOWN, code);
                }
                settled.map(code).find(|c| *c != 0).unwrap_or(0)
            };
            return tokio::select! {
                biased;
                _ = tokio::signal::ctrl_c() => {
                    eprintln!("devq: detached; the jobs go on");
                    Ok(INTERRUPTED)
                }
                waited = wait_many(client, &jobs, !any, limit) => waited.map(waited_out),
            };
        }
        Action::Cancel { job, force } => {
            let reply = if force {
                client.force_cancel(job).await?
            } else {
                client.cancel(job).await?
            };
            if json {
                say_json(&reply);
            } else {
                say(&format!("{}  {}", reply.job_id, reply.state.as_str()));
            }
        }
        Action::Audit { .. } => {
            return Err(DevqError::new(ErrorCode::NotImplemented, "audit reads the journal on the coordinator's host"))
        }
        Action::Node(_) | Action::Guard(_) => {
            return Err(DevqError::new(ErrorCode::NotImplemented, "node commands run on the manager"))
        }
        Action::Cache(action) => {
            use crate::cli::CacheAction;
            match &action {
                CacheAction::List | CacheAction::Status { .. } => {
                    let mut reply = client.cache_status().await?;
                    if let CacheAction::Status { key } = &action {
                        reply.keys.retain(|k| &k.key == key);
                        if reply.keys.is_empty() {
                            return Err(DevqError::new(ErrorCode::NotFound, format!("no cache key {key}; nothing is held for it")));
                        }
                    }
                    if json {
                        say_json(&reply);
                    } else {
                        for line in cache_lines(&reply) {
                            say(&line);
                        }
                    }
                }
                CacheAction::Drop { key, pr, repo, reason, forget_node } => {
                    let drop = busfactory_devq_core::api::CacheDrop {
                        key: key.clone(),
                        pr: *pr,
                        repo: repo.clone(),
                        reason: Some(reason.clone()),
                        forget_node: forget_node.clone(),
                    };
                    let done = client.cache_drop(&drop).await?;
                    if json {
                        say_json(&done);
                    } else {
                        say(&dropped_line(&done));
                    }
                }
            }
        }
        Action::Workers => {
            let reply = client.workers().await?;
            if !reply.backend_healthy {
                eprintln!(
                    "devq: the manager cannot be asked, so this list may be stale or empty: {}",
                    plain(reply.backend_error.as_deref().unwrap_or("no reason given"))
                );
            }
            if json {
                say_json(&reply);
            } else {
                for line in worker_lines(&reply) {
                    say(&line);
                }
                for gone in &reply.gone {
                    say(&plain(&gone.describe()));
                }
                say(&format!(
                    "pool now {}, most in the last 24h {}",
                    size(&reply.pool_now),
                    size(&reply.pool_peak_24h)
                ));
            }
        }
        Action::Queue => {
            let reply = client.queue().await?;
            if json {
                say_json(&reply);
            } else {
                say(&format!(
                    "{} queued, {} running or starting (the pool accepts {} unfinished jobs, {} per project)",
                    reply.queued, reply.outstanding, reply.accepted_limit, reply.per_project_limit
                ));
                for p in &reply.profiles {
                    say(&format!(
                        "{:<16}  {:>4} queued  oldest {}s",
                        plain(&p.profile),
                        p.queued,
                        p.oldest_wait_ms / 1000
                    ));
                }
                if let Some(head) = &reply.head {
                    say("head of the queue:");
                    for line in node_lines(head) {
                        say(&line);
                    }
                }
                if let Some(warning) = reply.warning() {
                    say(&format!("warning: {warning}"));
                }
            }
        }
        Action::Serve
        | Action::State(_)
        | Action::Config(_)
        | Action::Tune { reservations: false, .. }
        | Action::LabHost { .. }
        | Action::DiskProbe { .. }
        | Action::BackupDrill { .. }
        | Action::BackupRestore { .. }
        | Action::BackupStatus
        | Action::Failover { .. } => {
            return Err(DevqError::new(ErrorCode::Internal, "not a client action"))
        }
        Action::Probe { .. } => {
            return Err(DevqError::new(
                ErrorCode::Internal,
                "probe talks to the coordinator over HTTP",
            ))
        }
    }
    Ok(0)
}

pub fn worker_lines(reply: &WorkersResponse) -> Vec<String> {
    let mut lines = vec![format!(
        "{:<16}  {:<20}  {:<6}  {:<9}  {:<8}  {:<22}  {:<14}  RESERVED",
        "NAME", "HOSTNAME", "ARCH", "STATE", "ELIGIBLE", "CAPACITY", "DISK"
    )];
    for w in &reply.workers {
        let reason = w
            .availability_reason
            .as_deref()
            .map_or_else(String::new, |r| format!("  ({})", plain(r)));
        let note = if let Some(held) = w.held_back.as_deref() {
            format!("  held back: {}", plain(held))
        } else if !w.ineligible_reasons.is_empty() {
            format!("  {}", plain(&w.ineligible_reasons.join("; ")))
        } else {
            w.bound().map_or_else(String::new, |b| format!("  {b}"))
        };
        let tags = if w.labels.is_empty() {
            String::new()
        } else {
            format!("  [{}]", plain(&w.labels.join(",")))
        };
        let tags = if w.exclusive.is_empty() {
            tags
        } else {
            format!("{tags} only {} jobs", plain(&w.exclusive.join(",")))
        };
        let gpus = if w.gpus.is_none() {
            String::new()
        } else {
            let mut gpus = format!("  gpus {}/{}", w.gpus.reserved, w.gpus.total);
            if let Some(problem) = w.gpus.unhealthy.as_ref().or(w.gpus.problem.as_ref()) {
                gpus.push_str(&format!(" ({})", plain(problem)));
            }
            gpus
        };
        let measured = w.load.map_or_else(String::new, |l| {
            let cpu = match l.cpu_busy_pct {
                Some(busy) => format!("{busy}% busy, pressure {}%", l.cpu_pct),
                None => format!("pressure {}%", l.cpu_pct),
            };
            format!(
                "  measured cpu {cpu} io {}% mem {}% load {:.2}",
                l.io_pct,
                l.memory_pct,
                f64::from(l.load1_x100) / 100.0
            )
        });
        let io = reply
            .io_top
            .get(&w.id)
            .map_or_else(String::new, |top| format!("  {}", plain(&top.describe())));
        let why = format!("{reason}{note}{measured}{io}{gpus}{tags}");
        lines.push(format!(
            "{:<16}  {:<20}  {:<6}  {:<9}  {:<8}  {:<22}  {:<14}  {}{why}",
            plain(w.display_name()),
            plain(&w.hostname),
            format!("{:?}", w.platform.arch).to_lowercase(),
            format!("{:?}", w.availability).to_lowercase(),
            if w.eligible { "yes" } else { "no" },
            size(&w.total),
            disk_cell(w.disk.as_ref()),
            w.reserved.as_ref().map_or_else(|| "unknown".into(), size)
        ));
    }
    lines
}

fn disk_cell(disk: Option<&DiskInfo>) -> String {
    match disk {
        Some(DiskInfo {
            budget: Some(budget),
            reserved,
            ..
        }) => format!("{}/{}", format_bytes(*reserved), format_bytes(*budget)),
        Some(DiskInfo {
            free: Some(free), ..
        }) => format!("{} free", format_bytes(*free)),
        _ => "-".into(),
    }
}

pub fn read_load(proc_root: &Path) -> Option<NodeLoad> {
    let read = |name: &str| std::fs::read_to_string(proc_root.join(name)).ok();
    NodeLoad::from_proc(
        &read("pressure/cpu")?,
        &read("pressure/io")?,
        &read("pressure/memory")?,
        &read("loadavg")?,
    )
}

fn read_mem_available(proc_root: &Path) -> Option<u64> {
    let meminfo = std::fs::read_to_string(proc_root.join("meminfo")).ok()?;
    busfactory_devq_core::hardware::memory_available_bytes(&meminfo)
}

pub async fn probe(
    client: &HttpClient,
    node: &str,
    proc_root: &Path,
    interval: u64,
    once: bool,
    cards: Option<(&dyn crate::gpu_probe::CardQuery, u32)>,
) -> Result<u8, DevqError> {
    let mut pending = None;
    let mut timed_out_before = false;
    let mut sample_io = false;
    let mut io_before = None;
    let started = std::time::Instant::now();
    let sys_root = proc_root.parent().map_or_else(|| Path::new("/sys").to_path_buf(), |p| p.join("sys"));
    let cgroup_root = proc_root.parent().map_or_else(|| PathBuf::from("/host"), |p| p.join("host")).join("cgroup");
    let mut hardware = busfactory_devq_core::hardware::read(proc_root, &sys_root);
    let gpu_names = |answer: &Result<String, String>| {
        answer.as_ref().ok().map(|text| {
            busfactory_devq_core::hardware::gpu_names(text)
                .into_iter()
                .map(|model| busfactory_devq_core::worker::GpuCard { model: Some(model), vram_bytes: None })
                .collect::<Vec<_>>()
        })
    };
    let read_stat = || std::fs::read_to_string(proc_root.join("stat")).ok();
    let mut previous_stat = read_stat();
    loop {
        if once && previous_stat.is_some() {
            tokio::time::sleep(Duration::from_secs(1)).await;
        }
        let Some(load) = read_load(proc_root) else {
            if once {
                return Err(DevqError::new(
                    ErrorCode::Internal,
                    format!("cannot read pressure and load under {}", proc_root.display()),
                ));
            }
            eprintln!("devq probe: cannot read pressure and load under {}", proc_root.display());
            tokio::time::sleep(Duration::from_secs(interval.max(1))).await;
            continue;
        };
        let stat = read_stat();
        let load = NodeLoad {
            cpu_busy_pct: previous_stat
                .as_deref()
                .zip(stat.as_deref())
                .and_then(|(before, after)| NodeLoad::busy_between(before, after)),
            ..load
        };
        previous_stat = stat;
        if pending.is_none() {
            pending = cards.map(|(query, _)| query.list());
        }
        let expected = cards.map_or(0, |(_, expected)| expected);
        if once {
            let gpu = match pending.take() {
                Some(query) => {
                    let answer = query.await;
                    if let Some(cards) = gpu_names(&answer) {
                        hardware.gpus = cards;
                    }
                    Some(GpuProbe::from_query(answer, expected))
                }
                None => None,
            };
            let report = LoadReport { load, mem_available_bytes: read_mem_available(proc_root), gpu, hardware: Some(hardware), io_top: None };
            return client.send_report(node, &report).await.map(|_| 0);
        }
        let io_top = if sample_io {
            let after = busfactory_devq_core::io_attribution::read_snapshot(
                started.elapsed().as_millis() as u64,
                proc_root,
                &sys_root,
                &cgroup_root,
            );
            let top = io_before.as_ref().zip(after.as_ref()).and_then(|(b, a)| IoTop::between(b, a));
            io_before = after;
            top
        } else {
            io_before = None;
            None
        };
        let report = LoadReport { load, mem_available_bytes: read_mem_available(proc_root), gpu: None, hardware: Some(hardware.clone()), io_top };
        sample_io = match client.send_report(node, &report).await {
            Ok(asked) => asked,
            Err(e) => {
                eprintln!("devq probe: {}", plain(&e.message));
                false
            }
        };
        let wake = tokio::time::sleep(Duration::from_secs(interval.max(1)));
        tokio::pin!(wake);
        loop {
            tokio::select! {
                () = &mut wake => break,
                answer = async { pending.as_mut().expect("guarded").await }, if pending.is_some() => {
                    pending = None;
                    let timed_out = answer.as_ref().is_err_and(|e| crate::gpu_probe::is_timeout(e));
                    let hold = timed_out && !timed_out_before;
                    timed_out_before = timed_out;
                    if let Some(cards) = gpu_names(&answer) {
                        hardware.gpus = cards;
                    }
                    let gpu = GpuProbe::from_query(answer, expected);
                    if let (false, Some(fresh)) = (hold, read_load(proc_root)) {
                        let load = NodeLoad { cpu_busy_pct: load.cpu_busy_pct, ..fresh };
                        let report = LoadReport { load, mem_available_bytes: read_mem_available(proc_root), gpu: Some(gpu), hardware: Some(hardware.clone()), io_top: None };
                        if let Err(e) = client.send_report(node, &report).await {
                            eprintln!("devq probe: {}", plain(&e.message));
                        }
                    }
                }
            }
        }
    }
}

fn size(r: &ResourceRequest) -> String {
    format!(
        "{} cpu, {}",
        r.nano_cpus as f64 / 1e9,
        format_memory(r.memory_bytes)
    )
}

pub fn dropped_line(done: &busfactory_devq_core::api::CacheDropped) -> String {
    if done.destroying.is_empty() {
        return format!(
            "dropped {}: {} volumes, {} freed",
            done.keys.join(", "),
            done.volumes,
            format_bytes(done.bytes)
        );
    }
    format!(
        "destroying {}: {} volumes ({}) not removed yet because a node has not answered; it keeps trying, and busfactory --devq cache list shows the key until they are gone",
        done.destroying.join(", "),
        done.volumes,
        format_bytes(done.bytes)
    )
}

pub fn cache_lines(status: &busfactory_devq_core::api::CacheStatus) -> Vec<String> {
    let mut lines = Vec::new();
    for key in &status.keys {
        let pr = key.pr.map_or(String::new(), |pr| format!("  PR #{pr}"));
        let busy = if key.busy { "  busy" } else { "" };
        lines.push(format!("{}{pr}  {}  generation {}{busy}", plain(&key.key), key.state, key.generation));
        for copy in &key.copies {
            let doomed = if copy.doomed { "  going" } else { "" };
            lines.push(format!("    {}  {}  {}{doomed}", plain(&copy.node), plain(&copy.volume), format_bytes(copy.bytes)));
        }
    }
    if status.keys.is_empty() {
        lines.push("no cache keys".to_string());
    }
    for left in &status.leftovers {
        lines.push(format!("leftover: {} on {} has no key", plain(&left.volume), plain(&left.node)));
    }
    for over in &status.over_budget {
        lines.push(format!("over budget: {} holds {} of {}", plain(&over.node), format_bytes(over.bytes), format_bytes(over.max_bytes)));
    }
    lines
}

fn node_lines(placement: &Placement) -> Vec<String> {
    placement
        .nodes
        .iter()
        .map(|node| {
        let why = if node.blockers.is_empty() {
            "has room now".to_string()
        } else {
            node.blockers
                .iter()
                .map(blocker)
                .collect::<Vec<_>>()
                .join(", ")
        };
        let scored = node.score.map_or_else(String::new, |s| {
            let mut parts = vec![format!("room {}", s.room_permille)];
            parts.extend(s.io_pct.map(|p| format!("io {p}%")));
            parts.extend(match (s.cpu_busy_pct, s.cpu_pct) {
                (Some(busy), Some(p)) => Some(format!("cpu {busy}% busy, pressure {p}%")),
                (None, Some(p)) => Some(format!("cpu pressure {p}%")),
                _ => None,
            });
            format!(" (score {}: {})", s.total_permille, parts.join(", "))
        });
        format!("node     {}: {why}{scored}", plain(&node.worker))
        })
        .collect()
}

fn blocker(b: &Blocker) -> String {
    let cpus = |n: u64| n as f64 / 1e9;
    let gib = |n: u64| n as f64 / f64::from(1u32 << 30);
    match b {
        Blocker::Cpu {
            wanted_nano_cpus,
            free_nano_cpus,
        } => format!(
            "cpu (wants {}, free {})",
            cpus(*wanted_nano_cpus),
            cpus(*free_nano_cpus)
        ),
        Blocker::Memory {
            wanted_bytes,
            free_bytes,
        } => format!(
            "memory (wants {:.1} GiB, free {:.1} GiB)",
            gib(*wanted_bytes),
            gib(*free_bytes)
        ),
        Blocker::Disk {
            wanted_bytes,
            free_bytes,
        } => format!(
            "disk (wants {}, budget left {})",
            format_bytes(*wanted_bytes),
            format_bytes(*free_bytes)
        ),
        Blocker::Platform { wanted, node } => {
            format!("platform ({:?} wanted, node is {:?})", wanted.arch, node.arch)
        }
        Blocker::NotEligible => "not in this pool".to_string(),
        Blocker::NotReady { availability } => {
            format!("not ready ({})", format!("{availability:?}").to_lowercase())
        }
    }
}

pub fn list_lines(page: &busfactory_devq_core::api::ListPage) -> Vec<String> {
    let mut lines = vec![format!(
        "{:<36}  {:<21}  {:<12}  {:<28}  {:>9}  {:<8}  COMMAND",
        "JOB", "STATE", "BY", "OUTCOME", "PEAK", "CACHE"
    )];
    for job in &page.jobs {
        lines.push(format!(
            "{:<36}  {:<21}  {:<12}  {:<28}  {:>9}  {:<8}  {}",
            job.id.to_string(),
            job.state.as_str(),
            plain(&job.principal),
            plain(
                &job.attempt
                    .outcome
                    .as_ref()
                    .map_or_else(String::new, |o| o.summary())
            ),
            job.attempt
                .peak_memory_bytes
                .map_or_else(|| "-".into(), format_bytes),
            job.attempt.cache_start.map_or("-", |s| s.as_str()),
            plain(&job.request.argv.join(" "))
        ));
    }
    for w in &page.workers {
        lines.push(format!(
            "worker {}: reserved {} of {}",
            plain(&w.hostname),
            w.reserved.as_ref().map_or_else(|| "unknown".into(), size),
            size(&w.total)
        ));
    }
    lines
}

fn describe(job: &JobStatus) {
    for line in describe_lines(job) {
        say(&line);
    }
}

pub fn describe_lines(job: &JobStatus) -> Vec<String> {
    let mut lines = Vec::new();
    let mut say = |line: &str| lines.push(line.to_string());
    say(&format!("job      {}", job.id));
    say(&format!("state    {}", job.state.as_str()));
    if let Some(reason) = &job.reason {
        say(&format!("reason   {}", plain(reason)));
    }
    say(&format!("command  {}", plain(&job.request.argv.join(" "))));
    say(&format!("wants    {}", size(&job.request.resources)));
    say(&format!("attempt  {}", job.attempt.number));
    if let Some(peak) = job.attempt.peak_memory_bytes {
        say(&format!("peak     {}", format_bytes(peak)));
    }
    if let Some(anon) = job.attempt.peak_anon_bytes {
        say(&format!("anon     {}", format_bytes(anon)));
    }
    if let Some(usec) = job.attempt.cpu_usec {
        say(&format!("cpu time {:.1}s", usec as f64 / 1e6));
    }
    if let Some(start) = job.attempt.cache_start {
        say(&format!("cache    {}", start.as_str()));
    }
    if let Some(hint) = &job.hint {
        say(&format!("hint     {}", plain(hint)));
    }
    if let Some(placement) = &job.placement {
        if let Some(position) = placement.queue_position {
            say(&format!("queue    number {position}"));
        }
        for line in node_lines(placement) {
            say(&line);
        }
    }
    if let Some(worker) = &job.attempt.worker_id {
        say(&format!("worker   {}", plain(worker)));
    }
    if let Some(outcome) = &job.attempt.outcome {
        if let Some(code) = outcome.command_exit_code {
            say(&format!("exit     {code}"));
        }
        if let Some(message) = &outcome.message {
            say(&format!("ended    {}", plain(message)));
        }
    }
    lines
}

fn worktree(dir: &Path) -> Option<PathBuf> {
    dir.canonicalize()
        .ok()?
        .ancestors()
        .find(|a| a.join(".git").exists())
        .map(Path::to_path_buf)
}

fn workspace(
    config: &DevqConfig,
    here: &Path,
    asked: Option<&Path>,
) -> Result<Option<PathBuf>, DevqError> {
    let current = worktree(here);
    let real = match asked {
        Some(path) => here
            .join(path)
            .canonicalize()
            .ok()
            .filter(|p| p.is_dir())
            .ok_or_else(|| {
                DevqError::new(
                    ErrorCode::InvalidArgument,
                    format!("{} is not a directory", path.display()),
                )
            })?,
        None => match &current {
            Some(root) => root.clone(),
            None => return Ok(None),
        },
    };
    let configured = &config.client.workspace_roots;
    let allowed = if configured.is_empty() {
        current.is_some_and(|root| real.starts_with(root))
    } else {
        configured
            .iter()
            .filter_map(|r| r.canonicalize().ok())
            .any(|r| real.starts_with(r))
    };
    if !allowed {
        return Err(DevqError::new(
            ErrorCode::PermissionDenied,
            format!(
                "{} is outside the workspace roots; add it to client.workspace_roots in the devq config",
                real.display()
            ),
        ));
    }
    Ok(Some(real))
}

pub async fn stage_workspace(
    client: &dyn DevqClient,
    config: &DevqConfig,
    root: PathBuf,
) -> Result<String, DevqError> {
    let internal = |e: String| DevqError::new(ErrorCode::Internal, format!("packing: {e}"));
    let exclude = config.client.exclude.clone();
    let limits = SnapshotLimits {
        max_bytes: parse_bytes(&config.limits.max_snapshot)?,
        ..SnapshotLimits::default()
    };
    let mut scratch = tempfile::Builder::new();
    scratch.prefix("devq-snapshot-");
    #[cfg(unix)]
    scratch.permissions(std::os::unix::fs::PermissionsExt::from_mode(0o700));
    let scratch = scratch.tempdir().map_err(|e| internal(e.to_string()))?;
    let archive = scratch.path().join("source.tar.zst");
    let (packed, archive) = tokio::task::spawn_blocking(move || {
        let options = PackOptions {
            exclude: &exclude,
            limits,
            progress: None,
        };
        pack(&root, &archive, &options).map(|packed| (packed, archive))
    })
    .await
    .map_err(|e| internal(e.to_string()))??;
    eprintln!(
        "devq: packed {} files, {} bytes (limits.max_snapshot is {} bytes)",
        packed.manifest.file_count(),
        packed.manifest.total_bytes(),
        limits.max_bytes
    );
    if !packed.excluded.is_empty() {
        eprintln!(
            "devq: left out {} paths (secret patterns, nested repositories): {}",
            packed.excluded.len(),
            plain(
                &packed
                    .excluded
                    .iter()
                    .take(10)
                    .cloned()
                    .collect::<Vec<_>>()
                    .join(", ")
            )
        );
    }
    let asked = tokio::time::Instant::now();
    let mut pause = Duration::from_millis(250);
    let staged = loop {
        match client.stage(&packed.manifest, &archive).await {
            Err(e) if e.code == ErrorCode::QuotaExceeded && asked.elapsed() < RECONNECT => {
                if pause == Duration::from_millis(250) {
                    eprintln!("devq: waiting to send the source: {}", plain(&e.message));
                }
                tokio::time::sleep(pause).await;
                pause = (pause * 2).min(Duration::from_secs(4));
            }
            reply => break reply?,
        }
    };
    eprintln!(
        "devq: source: {} files, snapshot {}{}",
        packed.manifest.entries.len(),
        staged.digest,
        if staged.already_present {
            " (already there)"
        } else {
            ""
        }
    );
    Ok(staged.digest)
}

async fn send(
    job: JobArgs,
    config: &DevqConfig,
    client: &dyn DevqClient,
) -> Result<(SubmitResponse, String), DevqError> {
    if job.platform == Some(PlatformChoice::Any) {
        return Err(DevqError::new(
            ErrorCode::InvalidArgument,
            "--platform any needs run: it follows the first job to finish",
        ));
    }
    let (mut replies, shown) = send_all(job, config, client).await?;
    Ok((replies.remove(0), shown))
}

async fn send_all(
    job: JobArgs,
    config: &DevqConfig,
    client: &dyn DevqClient,
) -> Result<(Vec<SubmitResponse>, String), DevqError> {
    let seconds = |d: Option<String>| d.as_deref().map(parse_duration_seconds).transpose();
    let mut env = BTreeMap::new();
    for pair in &job.env {
        let (key, value) = pair.split_once('=').ok_or_else(|| {
            DevqError::new(ErrorCode::InvalidArgument, "--env takes KEY=VALUE")
        })?;
        env.insert(key.to_string(), value.to_string());
    }
    let here = std::env::current_dir()
        .and_then(|d| d.canonicalize())
        .map_err(|e| {
            DevqError::new(
                ErrorCode::InvalidArgument,
                format!("current directory: {e}"),
            )
        })?;
    let root = workspace(config, &here, job.workspace.as_deref())?;
    if job.extra_workspaces.len() > MAX_EXTRA_SNAPSHOTS {
        return Err(DevqError::new(
            ErrorCode::InvalidArgument,
            format!("at most {MAX_EXTRA_SNAPSHOTS} --extra-workspace"),
        ));
    }
    let mut extras: Vec<(String, PathBuf)> = Vec::new();
    for pair in &job.extra_workspaces {
        let (name, dir) = pair
            .split_once('=')
            .filter(|(name, dir)| is_env_name(name) && !dir.is_empty())
            .ok_or_else(|| {
                DevqError::new(
                    ErrorCode::InvalidArgument,
                    "--extra-workspace takes NAME=DIR, where NAME is a variable name (letters, digits and _, not starting with DEVQ_)",
                )
            })?;
        if env.contains_key(name) || extras.iter().any(|(taken, _)| taken == name) {
            return Err(DevqError::new(
                ErrorCode::InvalidArgument,
                format!("{name} is set more than once"),
            ));
        }
        let tree = workspace(config, &here, Some(Path::new(dir)))?;
        extras.extend(tree.map(|tree| (name.to_string(), tree)));
    }
    let shown = root.as_deref().unwrap_or(&here).display().to_string();
    let under = root
        .as_deref()
        .and_then(|root| here.strip_prefix(root).ok())
        .filter(|under| !under.as_os_str().is_empty())
        .and_then(Path::to_str)
        .map(str::to_string);
    let pattern = |required| move |glob| ArtifactPattern { glob, required };
    let any = job.platform == Some(PlatformChoice::Any);
    let platform = match job.platform {
        Some(PlatformChoice::Amd64) => Some(Platform { arch: Arch::Amd64 }),
        Some(PlatformChoice::Arm64) => Some(Platform { arch: Arch::Arm64 }),
        _ => None,
    };
    let branch = root
        .as_deref()
        .filter(|_| {
            job.profile
                .as_deref()
                .and_then(|name| config.profile(name).ok())
                .is_some_and(|p| p.cache_key.as_deref() == Some("branch"))
        })
        .and_then(|root| {
            let git = |args: &[&str]| {
                std::process::Command::new("git")
                    .args(args)
                    .current_dir(root)
                    .output()
                    .ok()
                    .filter(|o| o.status.success())
                    .map(|o| String::from_utf8_lossy(&o.stdout).trim().to_string())
                    .filter(|s| !s.is_empty())
            };
            let branch = git(&["symbolic-ref", "--short", "-q", "HEAD"])?;
            let repo_id = git(&["config", "--get", "remote.origin.url"]).unwrap_or_else(|| {
                root.file_name()
                    .map(|n| n.to_string_lossy().into_owned())
                    .unwrap_or_default()
            });
            Some(busfactory_devq_core::request::branch_key(&repo_id, &branch))
        });
    let spec = JobSpec {
        argv: job.argv,
        profile: job.profile,
        cpu: job.cpu,
        memory: job.memory,
        disk: job.disk,
        image: job.image,
        platform,
        cwd: job.cwd.or(under),
        execution_timeout_seconds: seconds(job.timeout)?,
        queue_timeout_seconds: seconds(job.queue_timeout)?,
        priority: job.priority,
        requires: job.requires,
        gpus: job.gpus,
        retries: job.retries,
        retry_on_timeout: job.retry_on.is_some(),
        env,
        artifacts: job
            .artifacts
            .into_iter()
            .map(pattern(false))
            .chain(job.required_artifacts.into_iter().map(pattern(true)))
            .collect(),
        idempotency_key: job.idempotency_key,
        cache_key: job.cache_key,
        pr: job.pr,
        repo: job.repo,
        cache_reset: job.cache_reset,
        class: job.class,
        branch,
        project: job.project,
        agent: job.agent,
        ..JobSpec::default()
    };
    let mut requests = if any {
        config.fan_out(spec)?
    } else {
        vec![config.request(spec)?]
    };
    if let Ok(pool) = client.images().await {
        for request in &requests {
            if !pool.images.contains_key(&request.image) {
                return Err(unknown_image_alias(&request.image, &pool.images));
            }
        }
    }
    if let Some(said) = root
        .as_deref()
        .and_then(|root| busfactory_devq_core::toolchain::warning(config, &requests[0].image, root))
    {
        eprintln!("devq: warning: {said}");
    }
    match root {
        Some(root) => {
            let digest = stage_workspace(client, config, root).await?;
            for request in &mut requests {
                request.snapshot = Some(digest.clone());
            }
        }
        None => eprintln!(
            "devq: not in a git worktree, so no source is sent; the command runs on the image alone"
        ),
    }
    for (name, tree) in extras {
        let digest = stage_workspace(client, config, tree).await?;
        for request in &mut requests {
            request.extra_snapshots.insert(name.clone(), digest.clone());
        }
    }
    let mut replies = Vec::new();
    for request in &requests {
        let reply = client.submit(request).await.inspect_err(|e| {
            if e.code == ErrorCode::CoordinatorUnavailable {
                eprintln!(
                    "devq: the job may have been accepted; to try again without making a second one, add --idempotency-key {}",
                    request.idempotency_key
                );
            }
        })?;
        replies.push(reply);
    }
    Ok((replies, shown))
}

async fn first_finished(
    client: &dyn DevqClient,
    mut pending: Vec<SubmitResponse>,
) -> Result<SubmitResponse, DevqError> {
    let ids: Vec<String> = pending.iter().map(|r| r.job_id.to_string()).collect();
    eprintln!(
        "devq: one job per architecture, the first to succeed wins: {}",
        ids.join(" ")
    );
    let mut failed: Vec<SubmitResponse> = Vec::new();
    loop {
        let round = tokio::time::Instant::now();
        let mut at = 0;
        while at < pending.len() {
            let waited = client.wait(pending[at].job_id, 300).await?;
            if !waited.terminal {
                at += 1;
                continue;
            }
            let done = pending.remove(at);
            if waited.job.state == JobState::Succeeded {
                for other in &pending {
                    let _ = client.cancel(other.job_id).await;
                }
                return Ok(done);
            }
            failed.push(done);
        }
        if pending.is_empty() {
            return Ok(failed.remove(0));
        }
        if round.elapsed() < Duration::from_millis(200) {
            tokio::time::sleep(Duration::from_millis(200)).await;
        }
    }
}

#[derive(Clone, Copy, PartialEq)]
enum To {
    Streams,
    Stderr,
    Pages,
}

fn print(page: &LogPage, to: To) {
    if to == To::Pages {
        say_json(page);
        return;
    }
    for chunk in &page.chunks {
        let _ = match (to, chunk.stream) {
            (To::Streams, LogStream::Stdout) => {
                let mut out = std::io::stdout().lock();
                out.write_all(chunk.data.as_bytes())
                    .and_then(|()| out.flush())
            }
            (To::Streams, _) => std::io::stderr().write_all(chunk.data.as_bytes()),
            _ => {
                let safe: String = chunk
                    .data
                    .chars()
                    .filter(|c| !c.is_control() || matches!(c, '\n' | '\t'))
                    .collect();
                std::io::stderr().write_all(safe.as_bytes())
            }
        };
    }
}

async fn follow(
    client: &dyn DevqClient,
    job: JobId,
    mut cursor: u64,
    forever: bool,
    to: To,
) -> Result<(u64, bool), DevqError> {
    let mut lost: Option<tokio::time::Instant> = None;
    let mut reached = false;
    let mut state: Option<JobState> = None;
    let mut cut = false;
    loop {
        let page = match client.logs(job, cursor, MAX_LOG_PAGE_BYTES).await {
            Ok(page) => page,
            Err(e) if forever && reached && e.code == ErrorCode::CoordinatorUnavailable => {
                let since = *lost.get_or_insert_with(|| {
                    eprintln!("devq: lost the coordinator, trying again: {}", e.message);
                    tokio::time::Instant::now()
                });
                if since.elapsed() >= RECONNECT {
                    return Err(e);
                }
                tokio::time::sleep(Duration::from_secs(1)).await;
                continue;
            }
            Err(e) => return Err(e),
        };
        lost = None;
        reached = true;
        let quiet = page.chunks.is_empty();
        if !quiet || (to == To::Pages && (page.eof || !forever)) {
            print(&page, to);
        }
        if page.truncated && !cut {
            cut = true;
            eprintln!("devq: some output was dropped to stay inside the pool's log limit");
        }
        cursor = page.next_cursor;
        if page.eof || (quiet && !forever) {
            return Ok((cursor, page.eof));
        }
        if quiet {
            let asked = tokio::time::Instant::now();
            match client.wait_change(job, MAX_WAIT_MS).await {
                Ok(now) => {
                    if to == To::Streams && state != Some(now.job.state) {
                        state = Some(now.job.state);
                        if let Some(reason) = &now.job.reason {
                            eprintln!("devq: {}: {}", now.job.state.as_str(), plain(reason));
                        }
                    }
                }
                Err(e) if e.code == ErrorCode::CoordinatorUnavailable => {}
                Err(e) => return Err(e),
            }
            if asked.elapsed() < Duration::from_millis(200) {
                tokio::time::sleep(Duration::from_millis(200)).await;
            }
        }
    }
}

async fn run_job(
    job: JobArgs,
    cancel_on_interrupt: bool,
    config: &DevqConfig,
    client: &dyn DevqClient,
    json: bool,
    sessions: &Path,
) -> Result<u8, DevqError> {
    let pending = match register::before(&job, sessions) {
        Ok(pending) => pending,
        Err(code) => return Ok(code),
    };
    let (mut replies, workspace) = send_all(job, config, client).await?;
    let reply = if replies.len() > 1 {
        first_finished(client, replies).await?
    } else {
        replies.remove(0)
    };
    let id = reply.job_id;
    let registered = match pending.after(&reply, &workspace) {
        Ok(registered) => registered,
        Err(code) => {
            eprintln!("devq: job {id}");
            if json {
                say_json(&register::with_registered(&reply, false));
            }
            return Ok(code);
        }
    };
    let to = if json { To::Stderr } else { To::Streams };
    let followed = async {
        eprintln!("devq: job {id}");
        follow(client, id, 0, true, to).await?;
        wait(client, id, None).await
    };
    let finished = |waited: &WaitResponse| {
        if json {
            say_json(&register::with_registered(waited, registered));
        }
        let outcome = waited.job.attempt.outcome.as_ref();
        let code = outcome.map_or(exit::UNKNOWN, |o| o.exit_code());
        if code != 0 {
            let why = outcome.and_then(|o| o.message.as_deref()).unwrap_or("");
            eprintln!(
                "devq: job {id} ended {} {}",
                waited.job.state.as_str(),
                plain(why)
            );
        }
        code
    };
    tokio::select! {
        biased;
        _ = tokio::signal::ctrl_c() => {}
        waited = followed => return waited.map(|w| finished(&w)),
    }
    if !cancel_on_interrupt {
        eprintln!("devq: detached; job {id} goes on. Come back with: busfactory --devq logs {id} --follow");
        return Ok(INTERRUPTED);
    }
    eprintln!("devq: cancelling job {id}; interrupt again to stop waiting for it");
    client.cancel(id).await?;
    tokio::select! {
        biased;
        _ = tokio::signal::ctrl_c() => {}
        waited = wait(client, id, Some(RECONNECT)) => {
            let waited = waited?;
            if waited.terminal {
                return Ok(finished(&waited));
            }
        }
    }
    eprintln!(
        "devq: the cancel is asked for but not confirmed; see: busfactory --devq status {id}"
    );
    Ok(INTERRUPTED)
}

async fn wait(
    client: &dyn DevqClient,
    job: JobId,
    limit: Option<Duration>,
) -> Result<WaitResponse, DevqError> {
    let started = tokio::time::Instant::now();
    client.status(job).await?;
    let mut lost: Option<tokio::time::Instant> = None;
    loop {
        let left = limit.map(|l| l.saturating_sub(started.elapsed()));
        let slice = left.map_or(MAX_WAIT_MS, |l| {
            u64::try_from(l.as_millis()).map_or(MAX_WAIT_MS, |ms| ms.min(MAX_WAIT_MS))
        });
        let asked = tokio::time::Instant::now();
        match client.wait(job, slice).await {
            Ok(reply) if reply.terminal => return Ok(reply),
            Ok(reply) => {
                lost = None;
                if left.is_some_and(|l| l.is_zero()) {
                    return Ok(reply);
                }
                if asked.elapsed() < Duration::from_millis(200) {
                    tokio::time::sleep(Duration::from_millis(200)).await;
                }
            }
            Err(e) if e.code == ErrorCode::CoordinatorUnavailable => {
                let since = *lost.get_or_insert_with(|| {
                    eprintln!("devq: lost the coordinator, trying again: {}", e.message);
                    asked
                });
                if since.elapsed() >= RECONNECT || left.is_some_and(|l| l.is_zero()) {
                    return Err(e);
                }
                tokio::time::sleep(Duration::from_secs(1)).await;
            }
            Err(e) => return Err(e),
        }
    }
}

async fn wait_many(
    client: &dyn DevqClient,
    jobs: &[JobId],
    all: bool,
    limit: Option<Duration>,
) -> Result<WaitManyResponse, DevqError> {
    let started = tokio::time::Instant::now();
    let mut lost: Option<tokio::time::Instant> = None;
    loop {
        let left = limit.map(|l| l.saturating_sub(started.elapsed()));
        let slice = left.map_or(MAX_WAIT_MS, |l| {
            u64::try_from(l.as_millis()).map_or(MAX_WAIT_MS, |ms| ms.min(MAX_WAIT_MS))
        });
        let asked = tokio::time::Instant::now();
        match client.wait_many(jobs, all, slice).await {
            Ok(reply) if reply.done => return Ok(reply),
            Ok(reply) => {
                lost = None;
                if left.is_some_and(|l| l.is_zero()) {
                    return Ok(reply);
                }
                if asked.elapsed() < Duration::from_millis(200) {
                    tokio::time::sleep(Duration::from_millis(200)).await;
                }
            }
            Err(e) if e.code == ErrorCode::CoordinatorUnavailable => {
                let since = *lost.get_or_insert_with(|| {
                    eprintln!("devq: lost the coordinator, trying again: {}", e.message);
                    asked
                });
                if since.elapsed() >= RECONNECT || left.is_some_and(|l| l.is_zero()) {
                    return Err(e);
                }
                tokio::time::sleep(Duration::from_secs(1)).await;
            }
            Err(e) => return Err(e),
        }
    }
}
