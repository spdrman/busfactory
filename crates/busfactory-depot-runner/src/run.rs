use std::collections::HashSet;
use std::fs::{DirBuilder, File, OpenOptions};
use std::io::Write;
use std::os::unix::fs::{DirBuilderExt, FileExt, OpenOptionsExt};
use std::os::unix::process::ExitStatusExt;
use std::path::{Path, PathBuf};
use std::process::{ExitStatus, Stdio};
use std::sync::{Arc, Mutex, PoisonError};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use busfactory_depot_core::api::{ParcelCount, ParcelInfo};
use busfactory_depot_core::cache::{parse_sccache_stats, CacheReport};
use busfactory_depot_core::luggage::{unpack, LuggageLimits, LuggageManifest};
use busfactory_depot_core::outcome::exit;
use busfactory_depot_core::report::{
    parcel_matcher, FinalReport, LogChunk, LogStream, PassengerManifest, Termination,
    DEFAULT_REPORT_RETRY_SECONDS, MAX_PARCEL_FILES, TRIP_ENV, URL_ENV,
};
use busfactory_depot_core::request::is_env_name;
use rustix::process::{kill_process_group, Pid, Signal};
use sha2::{Digest, Sha256};
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWriteExt};
use tokio::process::{Child, Command};
use tokio::signal::unix::{signal, SignalKind};
use tokio::sync::{mpsc, watch, Notify};
use tokio::time::Instant;

use crate::coordinator::{backoff, Coordinator, Failure};

const INHERITED: [&str; 7] = [
    "PATH",
    "LANG",
    "LC_ALL",
    "TZ",
    "CARGO_HOME",
    "RUSTUP_HOME",
    "RUSTUP_TOOLCHAIN",
];
const GRACE: Duration = Duration::from_secs(5);
const DRAIN: Duration = Duration::from_secs(2);
const BATCH: usize = 32;
const PAGE_BYTES: u64 = 4096;
const STALL_WINDOW: Duration = Duration::from_secs(300);
const STALL_WARN_PERCENT: u64 = 50;

pub async fn trip() -> Result<u8, String> {
    let mut term = signal(SignalKind::terminate()).map_err(|e| e.to_string())?;
    let mut int = signal(SignalKind::interrupt()).map_err(|e| e.to_string())?;
    let var = |name: &str| std::env::var(name).map_err(|_| format!("{name} is not set"));
    let id = var(TRIP_ENV)?;
    let coordinator = Coordinator::connect(&var(URL_ENV)?, &id)?;
    let begun = Instant::now();
    let startup = begun + Duration::from_secs(DEFAULT_REPORT_RETRY_SECONDS);
    let manifest: PassengerManifest = coordinator.get("manifest", startup).await?;
    if manifest.trip_id.to_string() != id {
        return Err("the manifest is for another trip".into());
    }

    let work = std::env::var_os("DEPOT_WORK_DIR")
        .map(PathBuf::from)
        .unwrap_or_else(|| std::env::temp_dir().join("depot"));
    std::fs::create_dir_all(&work).map_err(|e| format!("cannot create the work directory: {e}"))?;
    let dir = work.join(manifest.trip_id.to_string());
    let private = |path: &Path| {
        DirBuilder::new()
            .mode(0o700)
            .create(path)
            .map_err(|e| format!("cannot create {}: {e}", path.display()))
    };
    let keep = std::env::var_os("DEPOT_KEEP_WORK").map(|_| work.clone());
    if keep.is_some() {
        crate::keep::clear_scratch(&work)?;
    }
    private(&dir)?;
    private(&dir.join("tmp"))?;
    let kept = keep
        .as_ref()
        .map(|work| {
            crate::keep::begin(
                work,
                &crate::keep::Settings::from_env(&manifest.trip_id.to_string()),
            )
        })
        .transpose()?;

    let mut report = FinalReport {
        ticket_id: manifest.ticket_id,
        trip_id: manifest.trip_id,
        termination: Termination::Cancelled,
        command_exit_code: None,
        signal: None,
        started_at_ms: now_ms(),
        finished_at_ms: 0,
        last_log_seq: 0,
        logs_truncated: false,
        parcels: Vec::new(),
        parcel_counts: Vec::new(),
        missing_parcels: manifest
            .parcels
            .iter()
            .filter(|a| a.required)
            .map(|a| a.glob.clone())
            .collect(),
        oom_killed: false,
        peak_memory_bytes: None,
        peak_anon_bytes: None,
        cpu_usec: None,
        memory_stall_percent: None,
        refault_bytes: None,
        message: None,
        collection_error: None,
        cache: None,
        keep: None,
    };

    let retry = Duration::from_secs(manifest.report_retry_seconds);
    let mut ended_at: Option<Instant> = None;
    let mut mid_line = false;
    let mut stopping = false;
    let source = keep.as_ref().map_or_else(
        || dir.join("src"),
        |work| work.join(crate::keep::SOURCE_DIR),
    );
    let target = keep.as_ref().map_or_else(
        || dir.join("target"),
        |work| work.join(crate::keep::TARGET_DIR),
    );
    let prepared = tokio::select! {
        prepared = fetch_source(&coordinator, &manifest, &dir, &source, keep.as_deref(), startup) => Some(prepared),
        _ = term.recv() => None,
        _ = int.recv() => None,
    };
    match prepared {
        None => {}
        Some(Err(Unready::Unavailable(message))) => return Err(message),
        Some(Err(Unready::Invalid(message))) => {
            report.termination = Termination::LuggageInvalid;
            report.message = Some(message);
        }
        Some(Ok(())) => {
            let oom_before = oom_kills();
            let cpu_before = cpu_usec();
            let stall_before = memory_stall_usec();
            let refaults_before = refault_pages();
            let anon_samples = Mutex::new(Vec::new());
            let command_began = Instant::now();
            match spawn(&manifest, &dir, &source, &target) {
                Err(message) => {
                    report.termination = Termination::SpawnFailed;
                    report.message = Some(message);
                }
                Ok(mut child) => {
                    report.started_at_ms = now_ms();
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
                    let warnings = send.clone();
                    drop(send);
                    let spool = Arc::new(Mutex::new(Spool::create(&dir.join("spool"))?));
                    let news = Arc::new(Notify::new());
                    let (finished, finish_line) = watch::channel(None);
                    let logs = tokio::spawn(forward(
                        receive,
                        manifest.max_log_bytes,
                        spool.clone(),
                        news.clone(),
                    ));
                    async fn ship(
                        coordinator: Coordinator,
                        spool: Arc<Mutex<Spool>>,
                        news: Arc<Notify>,
                        mut finished: watch::Receiver<Option<Instant>>,
                    ) {
                        let (mut acked, mut failures) = (0u64, 0u32);
                        loop {
                            let (batch, last) = {
                                let spool = locked(&spool);
                                (spool.read(acked, BATCH), spool.last())
                            };
                            let deadline = *finished.borrow();
                            let Some(newest) = batch.last().map(|c| c.seq) else {
                                if deadline.is_some() {
                                    return;
                                }
                                tokio::select! {
                                    () = news.notified() => {}
                                    _ = finished.changed() => {}
                                    () = tokio::time::sleep(Duration::from_secs(1)) => {}
                                }
                                continue;
                            };
                            match coordinator.post_logs(&batch).await {
                                Ok(reply) => {
                                    let stored = reply.map_or(newest, |seq| seq.min(last));
                                    if stored > acked {
                                        (acked, failures) = (stored, 0);
                                        continue;
                                    }
                                    if reply.is_some() {
                                        acked = stored;
                                    }
                                }
                                Err(Failure::Fatal(message)) => {
                                    eprintln!("depot-runner: logs stop here for the coordinator: {message}");
                                    return;
                                }
                                Err(Failure::Retry(_)) => {}
                            }
                            let wait = backoff(failures);
                            failures += 1;
                            let deadline = *finished.borrow();
                            if deadline.is_some_and(|d| Instant::now() + wait >= d) {
                                return;
                            }
                            tokio::select! {
                                () = tokio::time::sleep(wait) => {}
                                _ = finished.changed() => {}
                            }
                        }
                    }

                    let shipping =
                        tokio::spawn(ship(coordinator.clone(), spool, news, finish_line));

                    let deadline = Duration::from_secs(manifest.execution_timeout_seconds);
                    let mut starved_message = None;
                    let (stopped, status) = tokio::select! {
                        status = child.wait() => (None, status),
                        message = starvation(
                            manifest.max_memory_stall_seconds,
                            stall_before.unwrap_or(0),
                            refaults_before.unwrap_or(0),
                            &anon_samples,
                            warnings,
                        ) => {
                            starved_message = Some(message);
                            (Some(Termination::MemoryStarved), stop(&mut child, group).await)
                        }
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
                    if starved_message.is_some() {
                        report.message = starved_message;
                    }
                    let end = tokio::time::Instant::now() + DRAIN;
                    for mut reader in readers {
                        if tokio::time::timeout_at(end, &mut reader).await.is_err() {
                            reader.abort();
                            report.logs_truncated = true;
                        }
                    }
                    let (last, truncated, open) =
                        logs.await.map_err(|e| format!("log task: {e}"))?;
                    mid_line = open;
                    report.last_log_seq = last;
                    report.logs_truncated |= truncated;
                    let coordinator_stops =
                        begun + Duration::from_secs(manifest.execution_timeout_seconds) + retry;
                    let now = Instant::now();
                    let until = (now + retry)
                        .min(coordinator_stops.checked_sub(GRACE).unwrap_or(begun))
                        .max(now);
                    ended_at = Some(until);
                    let _ = finished.send(Some(until));
                    tokio::select! {
                        _ = shipping => {}
                        _ = term.recv() => stopping = true,
                        _ = int.recv() => stopping = true,
                    }
                    if stopping {
                        ended_at = Some(Instant::now());
                    }
                }
            }
            let elapsed_usec = u64::try_from(command_began.elapsed().as_micros())
                .unwrap_or(u64::MAX)
                .max(1);
            report.memory_stall_percent =
                memory_stall_usec()
                    .zip(stall_before)
                    .map(|(after, before)| {
                        u32::try_from((after.saturating_sub(before) * 100 / elapsed_usec).min(100))
                            .unwrap_or(100)
                    });
            report.refault_bytes = refault_pages()
                .zip(refaults_before)
                .map(|(after, before)| after.saturating_sub(before) * PAGE_BYTES);
            report.oom_killed = oom_kills() > oom_before;
            report.peak_memory_bytes = peak_memory();
            const MIN_ANON_SAMPLES: usize = 2;
            let mut sampled = anon_samples
                .into_inner()
                .unwrap_or_else(PoisonError::into_inner);
            report.peak_anon_bytes = if sampled.len() < MIN_ANON_SAMPLES {
                None
            } else {
                sampled.extend(anon_bytes());
                sampled.into_iter().max()
            };
            report.cpu_usec = cpu_usec()
                .zip(cpu_before)
                .map(|(after, before)| after.saturating_sub(before));
            if matches!(
                report.termination,
                Termination::Exited | Termination::Signalled | Termination::TimedOut
            ) && !manifest.parcels.is_empty()
                && !stopping
            {
                let until = ended_at.unwrap_or_else(|| Instant::now() + retry);
                tokio::select! {
                    () = parcels(&coordinator, &manifest, &source, &mut report, until) => {}
                    _ = term.recv() => {
                        report.collection_error = Some("stopped while sending parcels".into());
                    }
                }
            }
        }
    }
    report.keep = kept;
    if let Some(work) = &keep {
        let clean = matches!(
            report.termination,
            Termination::Exited
                | Termination::Signalled
                | Termination::SpawnFailed
                | Termination::LuggageInvalid
        ) && !report.oom_killed;
        let bytes = crate::keep::end(work, clean).unwrap_or(0);
        if let Some(kept) = report.keep.as_mut() {
            kept.bytes = bytes;
        }
    }
    report.finished_at_ms = now_ms();
    let delivered = coordinator
        .report(
            &report,
            ended_at.unwrap_or_else(|| Instant::now() + retry),
            mid_line,
        )
        .await;
    if keep.is_some() || std::env::var_os("DEPOT_WORK_OWNED").is_none() {
        let _ = std::fs::remove_dir_all(&dir);
    }
    if let Err(error) = delivered {
        let spooled = std::env::var_os("DEPOT_SPOOL_DIR").map(|spool_dir| {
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
            Some(Ok(path)) => eprintln!("depot-runner: report kept in {}: {error}", path.display()),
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
        Termination::MemoryStarved => 137,
        Termination::Cancelled => exit::CANCELLED,
        Termination::LuggageInvalid => exit::INFRASTRUCTURE,
        Termination::SpawnFailed => 127,
    })
}

async fn cache_stats(manifest: &PassengerManifest, dir: &Path) -> Option<CacheReport> {
    let mut command = Command::new("sccache");
    command
        .args(["--show-stats", "--stats-format", "json"])
        .env_clear()
        .env("HOME", dir)
        .envs(
            manifest
                .env
                .iter()
                .filter(|(k, _)| !k.starts_with("DEPOT_")),
        )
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
    Unavailable(String),
    Invalid(String),
}

async fn fetch_source(
    coordinator: &Coordinator,
    manifest: &PassengerManifest,
    dir: &Path,
    source: &Path,
    keep: Option<&Path>,
    until: Instant,
) -> Result<(), Unready> {
    match (manifest.luggage.clone(), keep) {
        (Some(digest), _) => {
            fetch_tree(coordinator, "luggage", digest, dir, source, keep, until).await?
        }
        (None, Some(work)) => {
            crate::keep::sync(&dir.join("staged"), &LuggageManifest::new(Vec::new()), work)
                .map_err(Unready::Unavailable)?
        }
        (None, None) => {
            std::fs::create_dir(source).map_err(|e| Unready::Unavailable(e.to_string()))?
        }
    }
    for (name, digest) in &manifest.extra_luggage {
        if !is_env_name(name) {
            return Err(Unready::Invalid(format!("{name:?} cannot name a tree")));
        }
        let target = extra_tree(dir, name);
        if let Some(parent) = target.parent() {
            std::fs::create_dir_all(parent).map_err(|e| Unready::Unavailable(e.to_string()))?;
        }
        let path = format!("luggage/extra/{name}");
        fetch_tree(
            coordinator,
            &path,
            digest.clone(),
            dir,
            &target,
            None,
            until,
        )
        .await?;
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
    keep: Option<&Path>,
    until: Instant,
) -> Result<(), Unready> {
    let limits = LuggageLimits::default();
    let files: LuggageManifest = coordinator
        .get(&format!("{path}/manifest"), until)
        .await
        .map_err(Unready::Unavailable)?;
    let archive = dir.join("luggage.tar.zst");
    coordinator
        .download(
            &format!("{path}/archive"),
            &archive,
            limits.max_bytes + (256 << 20),
            until,
        )
        .await
        .map_err(Unready::Unavailable)?;
    let target = keep.map_or_else(|| target.to_path_buf(), |_| dir.join("staged"));
    let unpacked = tokio::task::spawn_blocking(move || {
        let result = unpack(&archive, &files, &digest, Some(&target), &limits);
        let _ = std::fs::remove_file(&archive);
        result.map(|()| (files, target))
    })
    .await
    .map_err(|e| Unready::Unavailable(e.to_string()))?
    .map_err(|e| Unready::Invalid(e.message))?;
    if let Some(work) = keep {
        let (files, staged) = unpacked;
        let work = work.to_path_buf();
        tokio::task::spawn_blocking(move || crate::keep::sync(&staged, &files, &work))
            .await
            .map_err(|e| Unready::Unavailable(e.to_string()))?
            .map_err(Unready::Unavailable)?;
    }
    Ok(())
}

fn assigned_gpus(vars: impl Iterator<Item = (String, String)>) -> Option<String> {
    let mut cards: Vec<String> = vars
        .filter(|(name, value)| name.starts_with("DOCKER_RESOURCE_") && !value.is_empty())
        .map(|(_, value)| value)
        .collect();
    cards.sort();
    (!cards.is_empty()).then(|| format!("depot: GPU {}\n", cards.join(", ")))
}

/// The argv as it was given, with no shell, in its own process group.
fn spawn(
    manifest: &PassengerManifest,
    dir: &Path,
    source: &Path,
    target: &Path,
) -> Result<Child, String> {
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
        .env("CARGO_TARGET_DIR", target)
        .envs(
            manifest
                .env
                .iter()
                .filter(|(k, _)| !k.starts_with("DEPOT_")),
        )
        .envs(
            manifest
                .extra_luggage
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

async fn parcels(
    coordinator: &Coordinator,
    manifest: &PassengerManifest,
    source: &Path,
    report: &mut FinalReport,
    until: Instant,
) {
    let mut problems = Vec::new();
    let mut patterns = Vec::new();
    for pattern in &manifest.parcels {
        match parcel_matcher(&pattern.glob) {
            Ok(matches) => patterns.push((pattern, matches)),
            Err(e) => problems.push(e.message),
        }
    }
    let wanted = |name: &str| patterns.iter().any(|(_, matches)| matches(name));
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
    let mut counts: Vec<ParcelCount> = patterns
        .iter()
        .map(|(pattern, matches)| ParcelCount {
            glob: pattern.glob.clone(),
            matched: found.iter().filter(|(name, _)| matches(name)).count() as u64,
            kept: 0,
        })
        .collect();
    if found.len() > MAX_PARCEL_FILES {
        problems.push(format!(
            "{} files matched and only {MAX_PARCEL_FILES} are kept",
            found.len()
        ));
        found.truncate(MAX_PARCEL_FILES);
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
            if used.saturating_add(size) > manifest.max_parcel_bytes {
                problems.push(format!(
                    "{name} does not fit in the passenger's parcel limit"
                ));
                continue;
            }
            if let Err(e) = coordinator
                .upload(&format!("parcels/{sha256}"), &path, until)
                .await
            {
                problems.push(format!("{name}: {e}"));
                continue;
            }
            used += size;
            sent.insert(sha256.clone());
        }
        report.parcels.push(ParcelInfo {
            id: format!("a{}", report.parcels.len() + 1),
            name,
            size,
            sha256,
        });
    }
    for (count, (_, matches)) in counts.iter_mut().zip(&patterns) {
        count.kept = report.parcels.iter().filter(|a| matches(&a.name)).count() as u64;
    }
    report.missing_parcels = manifest
        .parcels
        .iter()
        .filter(|a| a.required)
        .filter(|a| {
            parcel_matcher(&a.glob).map_or(true, |m| !report.parcels.iter().any(|f| m(&f.name)))
        })
        .map(|a| a.glob.clone())
        .collect();
    if report.missing_parcels.is_empty() {
        problems.extend(
            counts
                .iter()
                .filter(|count| count.matched == 0)
                .map(|count| format!("{} matched no files", count.glob)),
        );
    }
    report.parcel_counts = counts;
    if !problems.is_empty() {
        problems.truncate(8);
        report.collection_error = Some(problems.join("; "));
    }
}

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

struct Spool {
    file: File,
    ends: Vec<u64>,
}

impl Spool {
    fn create(path: &Path) -> Result<Self, String> {
        OpenOptions::new()
            .read(true)
            .append(true)
            .create_new(true)
            .mode(0o600)
            .open(path)
            .map(|file| Self {
                file,
                ends: Vec::new(),
            })
            .map_err(|e| format!("cannot create the log spool: {e}"))
    }

    fn append(&mut self, chunk: &LogChunk) -> std::io::Result<()> {
        let mut line = serde_json::to_vec(chunk).map_err(std::io::Error::other)?;
        line.push(b'\n');
        self.file.write_all(&line)?;
        let end = self.ends.last().copied().unwrap_or(0) + line.len() as u64;
        self.ends.push(end);
        Ok(())
    }

    fn last(&self) -> u64 {
        self.ends.len() as u64
    }

    fn read(&self, after: u64, count: usize) -> Vec<LogChunk> {
        let first = usize::try_from(after).unwrap_or(usize::MAX);
        if first >= self.ends.len() {
            return Vec::new();
        }
        let stop = (first + count).min(self.ends.len());
        let from = if first == 0 { 0 } else { self.ends[first - 1] };
        let mut bytes = vec![0u8; (self.ends[stop - 1] - from) as usize];
        if self.file.read_exact_at(&mut bytes, from).is_err() {
            return Vec::new();
        }
        bytes
            .split(|b| *b == b'\n')
            .filter_map(|line| serde_json::from_slice(line).ok())
            .collect()
    }
}

fn locked(spool: &Mutex<Spool>) -> std::sync::MutexGuard<'_, Spool> {
    spool.lock().unwrap_or_else(PoisonError::into_inner)
}

async fn forward(
    mut from: mpsc::Receiver<(LogStream, String)>,
    limit: u64,
    spool: Arc<Mutex<Spool>>,
    news: Arc<Notify>,
) -> (u64, bool, bool) {
    let (mut used, mut truncated, mut spooling, mut mid_line) = (0u64, false, true, false);
    let mut stdout = tokio::io::stdout();
    let mut stderr = tokio::io::stderr();
    while let Some(first) = from.recv().await {
        let mut item = Some(first);
        let mut batched = 0;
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
                if matches!(stream, LogStream::Stdout) {
                    mid_line = !data.ends_with('\n');
                }
                let out: &mut (dyn tokio::io::AsyncWrite + Unpin + Send) = match stream {
                    LogStream::Stdout => &mut stdout,
                    LogStream::Stderr => &mut stderr,
                };
                let _ = out.write_all(data.as_bytes()).await;
                let _ = out.flush().await;
                if spooling {
                    let mut spool = locked(&spool);
                    let chunk = LogChunk {
                        seq: spool.last() + 1,
                        stream,
                        data,
                        at_ms: now_ms(),
                    };
                    if let Err(error) = spool.append(&chunk) {
                        eprintln!("depot-runner: the log spool stopped: {error}");
                        spooling = false;
                        truncated = true;
                    }
                }
                batched += 1;
            }
            item = (batched < BATCH).then(|| from.try_recv().ok()).flatten();
        }
        news.notify_one();
    }
    let last = locked(&spool).last();
    (last, truncated, mid_line)
}

fn oom_kills() -> u64 {
    let path = std::env::var_os("DEPOT_MEMORY_EVENTS")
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
    let path = std::env::var_os("DEPOT_MEMORY_PEAK")
        .unwrap_or_else(|| "/sys/fs/cgroup/memory.peak".into());
    std::fs::read_to_string(path).ok()?.trim().parse().ok()
}

fn memory_stall_usec() -> Option<u64> {
    let path = std::env::var_os("DEPOT_MEMORY_PRESSURE")
        .unwrap_or_else(|| "/sys/fs/cgroup/memory.pressure".into());
    std::fs::read_to_string(path)
        .ok()?
        .lines()
        .find_map(|line| line.strip_prefix("full "))?
        .split_whitespace()
        .find_map(|field| field.strip_prefix("total="))?
        .parse()
        .ok()
}

fn refault_pages() -> Option<u64> {
    let path = std::env::var_os("DEPOT_MEMORY_STAT")
        .unwrap_or_else(|| "/sys/fs/cgroup/memory.stat".into());
    std::fs::read_to_string(path)
        .ok()?
        .lines()
        .find_map(|line| line.strip_prefix("workingset_refault_file "))?
        .trim()
        .parse()
        .ok()
}

fn anon_bytes() -> Option<u64> {
    let path = std::env::var_os("DEPOT_MEMORY_STAT")
        .unwrap_or_else(|| "/sys/fs/cgroup/memory.stat".into());
    let text = std::fs::read_to_string(path).ok()?;
    let field = |name: &str| {
        text.lines().find_map(|line| {
            line.strip_prefix(name)?
                .strip_prefix(' ')?
                .trim()
                .parse::<u64>()
                .ok()
        })
    };
    let kernel = field("kernel").unwrap_or_else(|| {
        ["kernel_stack", "pagetables", "slab_unreclaimable"]
            .into_iter()
            .filter_map(field)
            .sum()
    });
    Some(field("anon")? + kernel + field("shmem").unwrap_or(0))
}

async fn starvation(
    limit_seconds: Option<u64>,
    stall_base: u64,
    refault_base: u64,
    anon_samples: &Mutex<Vec<u64>>,
    warnings: mpsc::Sender<(LogStream, String)>,
) -> String {
    let poll = Duration::from_millis(
        std::env::var("DEPOT_MEMORY_POLL_MS")
            .ok()
            .and_then(|v| v.parse().ok())
            .unwrap_or(30_000),
    );
    let mut window: std::collections::VecDeque<(Instant, u64, u64)> =
        std::collections::VecDeque::from([(Instant::now(), stall_base, refault_base)]);
    let mut warned = false;
    let mut last = (Instant::now(), stall_base);
    let mut sustained = Duration::ZERO;
    loop {
        tokio::time::sleep(poll).await;
        if let Some(anon) = anon_bytes() {
            anon_samples
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .push(anon);
        }
        let (Some(stall), refaults) =
            (memory_stall_usec(), refault_pages().unwrap_or(refault_base))
        else {
            continue;
        };
        let now = Instant::now();
        window.push_back((now, stall, refaults));
        while window.len() > 2 && now.duration_since(window[1].0) >= STALL_WINDOW {
            window.pop_front();
        }
        let (since, stall_then, refaults_then) = window[0];
        let span_usec = u64::try_from(now.duration_since(since).as_micros())
            .unwrap_or(u64::MAX)
            .max(1);
        let percent = stall.saturating_sub(stall_then) * 100 / span_usec;
        if !warned && percent >= STALL_WARN_PERCENT {
            warned = true;
            let line = format!(
                "depot: memory-starved: {}% of the last {} min stalled, {} re-read, ask for more memory\n",
                percent.min(100),
                (span_usec / 60_000_000).max(1),
                format_gib(refaults.saturating_sub(refaults_then) * PAGE_BYTES),
            );
            let _ = warnings.send((LogStream::Stderr, line)).await;
        }
        let step = now.duration_since(last.0);
        let step_usec = u64::try_from(step.as_micros()).unwrap_or(u64::MAX).max(1);
        let step_percent = stall.saturating_sub(last.1) * 100 / step_usec;
        last = (now, stall);
        if step_percent >= STALL_WARN_PERCENT {
            sustained += step;
        } else {
            sustained = Duration::ZERO;
        }
        if let Some(limit) = limit_seconds {
            if sustained >= Duration::from_secs(limit) {
                return format!(
                    "stopped for memory starvation: stalled on memory at {}% or more for {}s straight, {} re-read, ask for more memory",
                    STALL_WARN_PERCENT,
                    sustained.as_secs(),
                    format_gib(refaults.saturating_sub(refault_base) * PAGE_BYTES),
                );
            }
        }
    }
}

fn format_gib(bytes: u64) -> String {
    format!("{:.1} GiB", bytes as f64 / (1u64 << 30) as f64)
}

fn cpu_usec() -> Option<u64> {
    let path =
        std::env::var_os("DEPOT_CPU_STAT").unwrap_or_else(|| "/sys/fs/cgroup/cpu.stat".into());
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
