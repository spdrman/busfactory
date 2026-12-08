//! The client actions of `busfactory --devq` (#414): submit, list, status, wait, cancel and
//! workers. `--json` puts the API's own bodies on stdout; everything else goes to stderr.

use std::collections::BTreeMap;
use std::io::Write;
use std::path::Path;
use std::time::Duration;

use aibus_devq_core::api::{ListQuery, WaitResponse, MAX_WAIT_MS};
use aibus_devq_core::client::DevqClient;
use aibus_devq_core::config::{discover, parse_duration_seconds, DevqConfig, JobSpec};
use aibus_devq_core::outcome::exit;
use aibus_devq_core::{ArtifactPattern, DevqError, ErrorCode, JobId, JobStatus, ResourceRequest};
use serde::Serialize;

use crate::cli::{Action, JobArgs};
use crate::client::HttpClient;

/// How long `wait` keeps asking an unreachable coordinator, which covers a restart.
const RECONNECT: Duration = Duration::from_secs(60);
/// The exit status of a Ctrl-C, as shells count it.
const INTERRUPTED: u8 = 130;

/// One line of output. A closed pipe (`| head`) ends nothing.
fn say(line: &str) {
    let _ = writeln!(std::io::stdout(), "{line}");
}

fn say_json(body: &impl Serialize) {
    say(&serde_json::to_string(body).unwrap_or_default());
}

/// Job text on a terminal: argv and engine messages may carry escape sequences.
fn plain(text: &str) -> String {
    text.chars()
        .map(|c| if c.is_control() { ' ' } else { c })
        .collect()
}

/// Reports a failure on stderr, as JSON when asked, and gives its exit status.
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

/// Runs one of the client actions; `cli::run` keeps the others.
pub fn run(action: Action, config: Option<&Path>, json: bool) -> u8 {
    let outcome = DevqConfig::load(discover(config).as_deref()).and_then(|config| {
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .map_err(|e| DevqError::new(ErrorCode::Internal, e.to_string()))?;
        runtime.block_on(async {
            let client = HttpClient::connect(&config)?;
            act(action, &config, &client, json).await
        })
    });
    outcome.unwrap_or_else(|e| failed(&e, json))
}

async fn act(
    action: Action,
    config: &DevqConfig,
    client: &dyn DevqClient,
    json: bool,
) -> Result<u8, DevqError> {
    match action {
        Action::Submit(job) => return submit(job, config, client, json).await,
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
                say(&format!(
                    "{:<36}  {:<21}  {:<12}  COMMAND",
                    "JOB", "STATE", "BY"
                ));
                for job in &page.jobs {
                    say(&format!(
                        "{:<36}  {:<21}  {:<12}  {}",
                        job.id.to_string(),
                        job.state.as_str(),
                        plain(&job.principal),
                        plain(&job.request.argv.join(" "))
                    ));
                }
                if let Some(next) = page.next_cursor {
                    eprintln!("devq: more jobs: --cursor {next}");
                }
            }
        }
        Action::Status { job } => {
            let status = client.status(job).await?;
            if json {
                say_json(&status);
            } else {
                describe(&status);
            }
        }
        Action::Wait { job, timeout } => {
            let limit = timeout
                .as_deref()
                .map(parse_duration_seconds)
                .transpose()?
                .map(Duration::from_secs);
            return tokio::select! {
                biased;
                _ = tokio::signal::ctrl_c() => {
                    eprintln!("devq: detached; job {job} goes on. Come back with: busfactory --devq wait {job}");
                    Ok(INTERRUPTED)
                }
                waited = wait(client, job, limit) => waited.map(|w| waited_out(&w, json)),
            };
        }
        Action::Cancel { job } => {
            let reply = client.cancel(job).await?;
            if json {
                say_json(&reply);
            } else {
                say(&format!("{}  {}", reply.job_id, reply.state.as_str()));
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
                say(&format!(
                    "{:<20}  {:<8}  {:<8}  {:<22}  RESERVED",
                    "WORKER", "STATE", "ELIGIBLE", "CAPACITY"
                ));
                for w in &reply.workers {
                    say(&format!(
                        "{:<20}  {:<8}  {:<8}  {:<22}  {}",
                        plain(&w.hostname),
                        format!("{:?}", w.availability).to_lowercase(),
                        if w.eligible { "yes" } else { "no" },
                        size(&w.total),
                        w.reserved.as_ref().map_or_else(|| "unknown".into(), size)
                    ));
                }
            }
        }
        _ => return Err(DevqError::new(ErrorCode::NotImplemented, "not built yet")),
    }
    Ok(0)
}

fn size(r: &ResourceRequest) -> String {
    format!(
        "{} cpu, {:.1} GiB",
        r.nano_cpus as f64 / 1e9,
        r.memory_bytes as f64 / f64::from(1u32 << 30)
    )
}

fn describe(job: &JobStatus) {
    say(&format!("job      {}", job.id));
    say(&format!("state    {}", job.state.as_str()));
    if let Some(reason) = &job.reason {
        say(&format!("reason   {}", plain(reason)));
    }
    say(&format!("command  {}", plain(&job.request.argv.join(" "))));
    say(&format!("wants    {}", size(&job.request.resources)));
    say(&format!("attempt  {}", job.attempt.number));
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
}

async fn submit(
    job: JobArgs,
    config: &DevqConfig,
    client: &dyn DevqClient,
    json: bool,
) -> Result<u8, DevqError> {
    if job.workspace.is_some() {
        return Err(DevqError::new(
            ErrorCode::NotImplemented,
            "--workspace: sending source is not built yet",
        ));
    }
    let seconds = |d: Option<String>| d.as_deref().map(parse_duration_seconds).transpose();
    let mut env = BTreeMap::new();
    for pair in &job.env {
        let (key, value) = pair.split_once('=').ok_or_else(|| {
            // The value may be a secret typed wrongly, so it is not repeated.
            DevqError::new(ErrorCode::InvalidArgument, "--env takes KEY=VALUE")
        })?;
        env.insert(key.to_string(), value.to_string());
    }
    let pattern = |required| move |glob| ArtifactPattern { glob, required };
    let request = config.request(JobSpec {
        argv: job.argv,
        profile: job.profile,
        cpu: job.cpu,
        memory: job.memory,
        image: job.image,
        cwd: job.cwd,
        execution_timeout_seconds: seconds(job.timeout)?,
        queue_timeout_seconds: seconds(job.queue_timeout)?,
        env,
        artifacts: job
            .artifacts
            .into_iter()
            .map(pattern(false))
            .chain(job.required_artifacts.into_iter().map(pattern(true)))
            .collect(),
        idempotency_key: job.idempotency_key,
        project: job.project,
        agent: job.agent,
        ..JobSpec::default()
    })?;
    eprintln!("devq: no source is sent yet; the command runs on the image alone");
    let reply = client.submit(&request).await.inspect_err(|e| {
        if e.code == ErrorCode::CoordinatorUnavailable {
            eprintln!(
                "devq: the job may have been accepted; to try again without making a second one, add --idempotency-key {}",
                request.idempotency_key
            );
        }
    })?;
    if json {
        say_json(&reply);
    } else {
        say(&reply.job_id.to_string());
    }
    Ok(0)
}

/// Repeats bounded waits until the job settles or `limit` passes. It never cancels anything.
async fn wait(
    client: &dyn DevqClient,
    job: JobId,
    limit: Option<Duration>,
) -> Result<WaitResponse, DevqError> {
    let started = tokio::time::Instant::now();
    // Asked once without retrying, so a wrong URL or job id fails at once.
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
                // A coordinator that answers early is not asked in a tight loop.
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

/// Prints what `wait` saw and picks the exit status.
fn waited_out(waited: &WaitResponse, json: bool) -> u8 {
    if json {
        say_json(waited);
    } else {
        describe(&waited.job);
    }
    if !waited.terminal {
        eprintln!("devq: gave up waiting; job {} goes on", waited.job.id);
        return exit::WAIT_EXPIRED;
    }
    waited
        .job
        .attempt
        .outcome
        .as_ref()
        .map_or(exit::UNKNOWN, |o| o.exit_code())
}
