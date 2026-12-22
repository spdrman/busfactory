//! One attempt, start to finish.

use std::collections::HashSet;
use std::fs::DirBuilder;
use std::os::unix::fs::DirBuilderExt;
use std::os::unix::process::ExitStatusExt;
use std::path::{Path, PathBuf};
use std::process::{ExitStatus, Stdio};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use busfactory_devq_core::api::ArtifactInfo;
use busfactory_devq_core::cache::{parse_sccache_stats, CacheReport};
use busfactory_devq_core::outcome::exit;
use busfactory_devq_core::report::{
    artifact_matcher, FinalReport, LogChunk, LogStream, RunnerManifest, Termination, ATTEMPT_ENV,
    MAX_ARTIFACT_FILES, URL_ENV,
};
use busfactory_devq_core::request::is_env_name;
use busfactory_devq_core::snapshot::{unpack, SnapshotLimits, SnapshotManifest};
use rustix::process::{kill_process_group, Pid, Signal};
use sha2::{Digest, Sha256};
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWriteExt};
use tokio::process::{Child, Command};
use tokio::signal::unix::{signal, SignalKind};
use tokio::sync::mpsc;

use crate::coordinator::Coordinator;

/// What the command inherits from the image, and nothing else.
const INHERITED: [&str; 7] = [
    "PATH",
    "LANG",
    "LC_ALL",
    "TZ",
    "CARGO_HOME",
    "RUSTUP_HOME",
    "RUSTUP_TOOLCHAIN",
];
/// Between TERM and KILL. Docker's own stop grace is 10 seconds, and the report has to fit after.
const GRACE: Duration = Duration::from_secs(5);
/// How long to wait for output after the process group is gone. Only a process that left the group
/// can still hold a pipe, and the container's end takes care of that one.
const DRAIN: Duration = Duration::from_secs(2);
const BATCH: usize = 32;

/// The runner's own exit code, or why nothing could be reported.
pub async fn attempt() -> Result<u8, String> {
    let mut term = signal(SignalKind::terminate()).map_err(|e| e.to_string())?;
    let mut int = signal(SignalKind::interrupt()).map_err(|e| e.to_string())?;
    let var = |name: &str| std::env::var(name).map_err(|_| format!("{name} is not set"));
    let id = var(ATTEMPT_ENV)?;
    let coordinator = Coordinator::connect(&var(URL_ENV)?, &id)?;
    let manifest: RunnerManifest = coordinator.get("manifest").await?;
    if manifest.attempt_id.to_string() != id {
        return Err("the manifest is for another attempt".into());
    }

    let work = std::env::var_os("DEVQ_WORK_DIR")
        .map(PathBuf::from)
        .unwrap_or_else(|| std::env::temp_dir().join("devq"));
    std::fs::create_dir_all(&work).map_err(|e| format!("cannot create the work directory: {e}"))?;
    // Not recursive, so a directory somebody else left here is refused.
    let dir = work.join(manifest.attempt_id.to_string());
    let private = |path: &Path| {
        DirBuilder::new()
            .mode(0o700)
            .create(path)
            .map_err(|e| format!("cannot create {}: {e}", path.display()))
    };
    private(&dir)?;
    private(&dir.join("tmp"))?;

    let mut report = FinalReport {
        job_id: manifest.job_id,
        attempt_id: manifest.attempt_id,
        termination: Termination::Cancelled,
        command_exit_code: None,
        signal: None,
        started_at_ms: now_ms(),
        finished_at_ms: 0,
        last_log_seq: 0,
        logs_truncated: false,
        artifacts: Vec::new(),
        // Until something matches and arrives, a required pattern is missing.
        missing_artifacts: manifest
            .artifacts
            .iter()
            .filter(|a| a.required)
            .map(|a| a.glob.clone())
            .collect(),
        oom_killed: false,
        peak_memory_bytes: None,
        cpu_usec: None,
        message: None,
        collection_error: None,
        cache: None,
    };

    let source = dir.join("src");
    let prepared = tokio::select! {
        prepared = fetch_source(&coordinator, &manifest, &dir, &source) => Some(prepared),
        _ = term.recv() => None,
        _ = int.recv() => None,
    };
    match prepared {
        None => {}
        Some(Err(Unready::Unavailable(message))) => return Err(message),
        Some(Err(Unready::Invalid(message))) => {
            report.termination = Termination::SnapshotInvalid;
            report.message = Some(message);
        }
        Some(Ok(())) => {
            let oom_before = oom_kills();
            let cpu_before = cpu_usec();
            match spawn(&manifest, &dir, &source) {
                Err(message) => {
                    report.termination = Termination::SpawnFailed;
                    report.message = Some(message);
                }
                Ok(mut child) => {
                    report.started_at_ms = now_ms();
                    // The child leads its own group, so its pid names the group.
                    let group = child.id().and_then(|id| Pid::from_raw(id as i32));
                    let (send, receive) = mpsc::channel(64);
                    let mut readers = Vec::new();
                    if let Some(out) = child.stdout.take() {
                        readers.push(tokio::spawn(read(LogStream::Stdout, out, send.clone())));
                    }
                    if let Some(err) = child.stderr.take() {
                        readers.push(tokio::spawn(read(LogStream::Stderr, err, send.clone())));
                    }
                    if let Some(line) = assigned_gpus(std::env::vars()) {
                        let _ = send.try_send((LogStream::Stderr, line));
                    }
                    drop(send);
                    let logs = tokio::spawn(forward(
                        coordinator.clone(),
                        receive,
                        manifest.max_log_bytes,
                    ));

                    let deadline = Duration::from_secs(manifest.execution_timeout_seconds);
                    let (stopped, status) = tokio::select! {
                        status = child.wait() => (None, status),
                        _ = tokio::time::sleep(deadline) => {
                            (Some(Termination::TimedOut), stop(&mut child, group).await)
                        }
                        _ = term.recv() => {
                            (Some(Termination::Cancelled), stop(&mut child, group).await)
                        }
                        _ = int.recv() => {
                            (Some(Termination::Cancelled), stop(&mut child, group).await)
                        }
                    };
                    if stopped.is_none() && manifest.env.contains_key("SCCACHE_DIR") {
                        report.cache = cache_stats(&manifest, &dir).await;
                    }
                    if let Some(group) = group {
                        let _ = kill_process_group(group, Signal::KILL);
                    }
                    let status = status.map_err(|e| format!("lost the command: {e}"))?;
                    ended(&mut report, stopped, status);
                    let end = tokio::time::Instant::now() + DRAIN;
                    for mut reader in readers {
                        if tokio::time::timeout_at(end, &mut reader).await.is_err() {
                            reader.abort();
                            report.logs_truncated = true;
                        }
                    }
                    let (last, truncated) = logs.await.map_err(|e| format!("log task: {e}"))?;
                    report.last_log_seq = last;
                    report.logs_truncated |= truncated;
                }
            }
            report.oom_killed = oom_kills() > oom_before;
            report.peak_memory_bytes = peak_memory();
            report.cpu_usec = cpu_usec()
                .zip(cpu_before)
                .map(|(after, before)| after.saturating_sub(before));
            // Not after a stop from outside: there is no time left to send anything.
            if matches!(
                report.termination,
                Termination::Exited | Termination::Signalled | Termination::TimedOut
            ) && !manifest.artifacts.is_empty()
            {
                tokio::select! {
                    () = artifacts(&coordinator, &manifest, &source, &mut report) => {}
                    _ = term.recv() => {
                        report.collection_error = Some("stopped while sending artifacts".into());
                    }
                }
            }
        }
    }
    report.finished_at_ms = now_ms();
    let delivered = coordinator.post("report", &report).await;
    let _ = std::fs::remove_dir_all(&dir);
    if let Err(error) = delivered {
        let spooled = std::env::var_os("DEVQ_SPOOL_DIR").map(|spool_dir| {
            crate::spool::write(
                std::path::Path::new(&spool_dir),
                &crate::spool::Spooled {
                    base: coordinator.base.clone(),
                    token: coordinator.token.clone(),
                    ca_pem: coordinator.ca_pem.clone(),
                    report: report.clone(),
                },
            )
        });
        match spooled {
            Some(Ok(path)) => eprintln!("devq-runner: report kept in {}: {error}", path.display()),
            _ => return Err(error),
        }
    }

    Ok(match report.termination {
        Termination::Exited => report
            .command_exit_code
            .and_then(|c| u8::try_from(c).ok())
            .unwrap_or(exit::INFRASTRUCTURE),
        Termination::Signalled => 128u8.saturating_add(report.signal.unwrap_or(0) as u8),
        Termination::TimedOut => exit::TIMED_OUT,
        Termination::Cancelled => exit::CANCELLED,
        Termination::SnapshotInvalid => exit::INFRASTRUCTURE,
        // What a shell says for a command it could not start.
        Termination::SpawnFailed => 127,
    })
}

async fn cache_stats(manifest: &RunnerManifest, dir: &Path) -> Option<CacheReport> {
    let mut command = Command::new("sccache");
    command
        .args(["--show-stats", "--stats-format", "json"])
        .env_clear()
        .env("HOME", dir)
        .envs(manifest.env.iter().filter(|(k, _)| !k.starts_with("DEVQ_")))
        .stdin(Stdio::null())
        .stderr(Stdio::null())
        .kill_on_drop(true);
    if let Some(path) = std::env::var_os("PATH") {
        command.env("PATH", path);
    }
    let output = tokio::time::timeout(Duration::from_secs(10), command.output())
        .await
        .ok()?
        .ok()?;
    parse_sccache_stats(&String::from_utf8_lossy(&output.stdout))
}

enum Unready {
    /// Could not be fetched: nothing is known about the snapshot, so nothing is reported.
    Unavailable(String),
    /// Fetched, and it is not what it claims to be.
    Invalid(String),
}

async fn fetch_source(
    coordinator: &Coordinator,
    manifest: &RunnerManifest,
    dir: &Path,
    source: &Path,
) -> Result<(), Unready> {
    match manifest.snapshot.clone() {
        Some(digest) => fetch_tree(coordinator, "snapshot", digest, dir, source).await?,
        None => std::fs::create_dir(source).map_err(|e| Unready::Unavailable(e.to_string()))?,
    }
    for (name, digest) in &manifest.extra_snapshots {
        if !is_env_name(name) {
            return Err(Unready::Invalid(format!("{name:?} cannot name a tree")));
        }
        let target = extra_tree(dir, name);
        if let Some(parent) = target.parent() {
            std::fs::create_dir_all(parent).map_err(|e| Unready::Unavailable(e.to_string()))?;
        }
        let path = format!("snapshot/extra/{name}");
        fetch_tree(coordinator, &path, digest.clone(), dir, &target).await?;
    }
    Ok(())
}

fn extra_tree(dir: &Path, name: &str) -> PathBuf {
    dir.join("extra").join(name)
}

async fn fetch_tree(
    coordinator: &Coordinator,
    path: &str,
    digest: String,
    dir: &Path,
    target: &Path,
) -> Result<(), Unready> {
    let limits = SnapshotLimits::default();
    let files: SnapshotManifest = coordinator
        .get(&format!("{path}/manifest"))
        .await
        .map_err(Unready::Unavailable)?;
    let archive = dir.join("snapshot.tar.zst");
    coordinator
        .download(
            &format!("{path}/archive"),
            &archive,
            limits.max_bytes + (256 << 20),
        )
        .await
        .map_err(Unready::Unavailable)?;
    let target = target.to_path_buf();
    tokio::task::spawn_blocking(move || {
        let result = unpack(&archive, &files, &digest, Some(&target), &limits);
        let _ = std::fs::remove_file(&archive);
        result
    })
    .await
    .map_err(|e| Unready::Unavailable(e.to_string()))?
    .map_err(|e| Unready::Invalid(e.message))
}

fn assigned_gpus(vars: impl Iterator<Item = (String, String)>) -> Option<String> {
    let mut cards: Vec<String> = vars
        .filter(|(name, value)| name.starts_with("DOCKER_RESOURCE_") && !value.is_empty())
        .map(|(_, value)| value)
        .collect();
    cards.sort();
    (!cards.is_empty()).then(|| format!("devq: GPU {}\n", cards.join(", ")))
}

/// The argv as it was given, with no shell, in its own process group.
fn spawn(manifest: &RunnerManifest, dir: &Path, source: &Path) -> Result<Child, String> {
    let root = source.canonicalize().map_err(|e| e.to_string())?;
    let cwd = root
        .join(&manifest.cwd)
        .canonicalize()
        .map_err(|e| format!("cwd {:?}: {e}", manifest.cwd))?;
    if !cwd.starts_with(&root) {
        return Err(format!("cwd {:?} leaves the workspace", manifest.cwd));
    }
    let (program, args) = manifest.argv.split_first().ok_or("the argv is empty")?;
    let mut command = Command::new(program);
    command.args(args).env_clear();
    for name in INHERITED {
        if let Some(value) = std::env::var_os(name) {
            command.env(name, value);
        }
    }
    command
        .env("HOME", dir)
        .env("TMPDIR", dir.join("tmp"))
        .envs(manifest.env.iter().filter(|(k, _)| !k.starts_with("DEVQ_")))
        .envs(
            manifest
                .extra_snapshots
                .keys()
                .map(|name| (name, extra_tree(dir, name))),
        )
        .current_dir(cwd)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .process_group(0)
        .kill_on_drop(true);
    command
        .spawn()
        .map_err(|e| format!("cannot run {program:?}: {e}"))
}

/// Sends every regular file under the working directory that matches a pattern, up to the job's
/// limit. Links are neither followed nor sent, so nothing outside the tree can be picked up. What
/// matched and could not be sent goes in `collection_error`.
async fn artifacts(
    coordinator: &Coordinator,
    manifest: &RunnerManifest,
    source: &Path,
    report: &mut FinalReport,
) {
    let mut problems = Vec::new();
    let mut patterns = Vec::new();
    for pattern in &manifest.artifacts {
        match artifact_matcher(&pattern.glob) {
            Ok(matches) => patterns.push(matches),
            Err(e) => problems.push(e.message),
        }
    }
    let wanted = |name: &str| patterns.iter().any(|matches| matches(name));
    // `spawn` checked that the working directory stays in the workspace; the command has run since.
    let inside = source.canonicalize().and_then(|root| {
        let cwd = root.join(&manifest.cwd).canonicalize()?;
        Ok(cwd.starts_with(&root).then_some(cwd))
    });
    let Ok(Some(cwd)) = inside else {
        report.collection_error =
            Some("the working directory is gone or left the workspace".into());
        return;
    };
    let mut found = Vec::new();
    let mut dirs = vec![cwd.clone()];
    while let Some(dir) = dirs.pop() {
        let Ok(entries) = std::fs::read_dir(&dir) else {
            problems.push(format!("cannot read {}", dir.display()));
            continue;
        };
        for entry in entries.flatten() {
            let Ok(kind) = entry.file_type() else {
                continue;
            };
            if kind.is_dir() {
                dirs.push(entry.path());
            } else if kind.is_file() {
                let path = entry.path();
                let Some(name) = path.strip_prefix(&cwd).ok().and_then(Path::to_str) else {
                    continue;
                };
                if wanted(name) {
                    found.push((name.to_string(), path));
                }
            }
        }
    }
    found.sort();
    if found.len() > MAX_ARTIFACT_FILES {
        problems.push(format!(
            "{} files matched and only {MAX_ARTIFACT_FILES} are kept",
            found.len()
        ));
        found.truncate(MAX_ARTIFACT_FILES);
    }
    let mut used = 0u64;
    let mut sent = HashSet::new();
    for (name, path) in found {
        let measured = path.clone();
        let digest = tokio::task::spawn_blocking(move || {
            let mut hash = Sha256::new();
            let size = std::io::copy(&mut std::fs::File::open(measured)?, &mut hash)?;
            let hex: String = hash.finalize().iter().map(|b| format!("{b:02x}")).collect();
            Ok::<_, std::io::Error>((hex, size))
        })
        .await;
        let Ok(Ok((sha256, size))) = digest else {
            problems.push(format!("cannot read {name}"));
            continue;
        };
        if !sent.contains(&sha256) {
            if used.saturating_add(size) > manifest.max_artifact_bytes {
                problems.push(format!("{name} does not fit in the job's artifact limit"));
                continue;
            }
            if let Err(e) = coordinator
                .upload(&format!("artifacts/{sha256}"), &path)
                .await
            {
                problems.push(format!("{name}: {e}"));
                continue;
            }
            used += size;
            sent.insert(sha256.clone());
        }
        report.artifacts.push(ArtifactInfo {
            id: format!("a{}", report.artifacts.len() + 1),
            name,
            size,
            sha256,
        });
    }
    report.missing_artifacts = manifest
        .artifacts
        .iter()
        .filter(|a| a.required)
        .filter(|a| {
            artifact_matcher(&a.glob).map_or(true, |m| !report.artifacts.iter().any(|f| m(&f.name)))
        })
        .map(|a| a.glob.clone())
        .collect();
    if !problems.is_empty() {
        problems.truncate(8);
        report.collection_error = Some(problems.join("; "));
    }
}

/// TERM to the group, then KILL for whatever is still there.
async fn stop(child: &mut Child, group: Option<Pid>) -> std::io::Result<ExitStatus> {
    if let Some(group) = group {
        let _ = kill_process_group(group, Signal::TERM);
    }
    if let Ok(status) = tokio::time::timeout(GRACE, child.wait()).await {
        return status;
    }
    if let Some(group) = group {
        let _ = kill_process_group(group, Signal::KILL);
    }
    child.wait().await
}

fn ended(report: &mut FinalReport, stopped: Option<Termination>, status: ExitStatus) {
    report.command_exit_code = status.code();
    report.signal = status.signal();
    report.termination = stopped.unwrap_or(match status.code() {
        Some(_) => Termination::Exited,
        None => Termination::Signalled,
    });
}

async fn read(
    stream: LogStream,
    mut from: impl AsyncRead + Unpin,
    to: mpsc::Sender<(LogStream, String)>,
) {
    let mut buffer = [0u8; 8192];
    let mut pending = Vec::new();
    loop {
        let n = from.read(&mut buffer).await.unwrap_or(0);
        pending.extend_from_slice(&buffer[..n]);
        // Keep back a character that the next read will finish.
        let keep = if n == 0 { 0 } else { unfinished(&pending) };
        let ready = pending.len() - keep;
        if ready > 0 {
            let text = String::from_utf8_lossy(&pending[..ready]).into_owned();
            pending.drain(..ready);
            if to.send((stream, text)).await.is_err() {
                return;
            }
        }
        if n == 0 {
            return;
        }
    }
}

/// How many bytes at the end are the start of a UTF-8 character.
fn unfinished(bytes: &[u8]) -> usize {
    for back in 1..=bytes.len().min(3) {
        let byte = bytes[bytes.len() - back];
        if byte & 0xC0 != 0x80 {
            let needs = match byte {
                0xF0.. => 4,
                0xE0.. => 3,
                0xC0.. => 2,
                _ => 1,
            };
            return if needs > back { back } else { 0 };
        }
    }
    0
}

/// Numbers the output, copies it to the container's own streams (so the manager has it too) and
/// sends it on, up to `limit` bytes. A coordinator that stops taking logs does not stop the job: the
/// report's last number shows the gap.
async fn forward(
    coordinator: Coordinator,
    mut from: mpsc::Receiver<(LogStream, String)>,
    limit: u64,
) -> (u64, bool) {
    let (mut seq, mut used, mut truncated, mut lost) = (0u64, 0u64, false, false);
    let mut stdout = tokio::io::stdout();
    let mut stderr = tokio::io::stderr();
    let mut next = from.recv().await;
    while let Some(first) = next.take() {
        let mut batch = Vec::new();
        let mut item = Some(first);
        while let Some((stream, mut data)) = item {
            let room = usize::try_from(limit - used).unwrap_or(usize::MAX);
            if data.len() > room {
                truncated = true;
                let mut end = room;
                while !data.is_char_boundary(end) {
                    end -= 1;
                }
                data.truncate(end);
                used = limit;
            } else {
                used += data.len() as u64;
            }
            if !data.is_empty() {
                let out: &mut (dyn tokio::io::AsyncWrite + Unpin + Send) = match stream {
                    LogStream::Stdout => &mut stdout,
                    LogStream::Stderr => &mut stderr,
                };
                let _ = out.write_all(data.as_bytes()).await;
                let _ = out.flush().await;
                seq += 1;
                batch.push(LogChunk {
                    seq,
                    stream,
                    data,
                    at_ms: now_ms(),
                });
            }
            item = (batch.len() < BATCH)
                .then(|| from.try_recv().ok())
                .flatten();
        }
        if !batch.is_empty() && !lost {
            if let Err(error) = coordinator.post("logs", &batch).await {
                eprintln!("devq-runner: logs stop here for the coordinator: {error}");
                lost = true;
            }
        }
        next = from.recv().await;
    }
    (seq, truncated)
}

/// The cgroup's count of processes killed for memory; 0 where it cannot be read.
fn oom_kills() -> u64 {
    let path = std::env::var_os("DEVQ_MEMORY_EVENTS")
        .unwrap_or_else(|| "/sys/fs/cgroup/memory.events".into());
    std::fs::read_to_string(path)
        .ok()
        .and_then(|text| {
            text.lines()
                .find_map(|line| line.strip_prefix("oom_kill "))
                .and_then(|count| count.trim().parse().ok())
        })
        .unwrap_or(0)
}

fn peak_memory() -> Option<u64> {
    let path =
        std::env::var_os("DEVQ_MEMORY_PEAK").unwrap_or_else(|| "/sys/fs/cgroup/memory.peak".into());
    std::fs::read_to_string(path).ok()?.trim().parse().ok()
}

fn cpu_usec() -> Option<u64> {
    let path =
        std::env::var_os("DEVQ_CPU_STAT").unwrap_or_else(|| "/sys/fs/cgroup/cpu.stat".into());
    std::fs::read_to_string(path)
        .ok()?
        .lines()
        .find_map(|line| line.strip_prefix("usage_usec "))?
        .trim()
        .parse()
        .ok()
}

fn now_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_millis() as u64)
}
