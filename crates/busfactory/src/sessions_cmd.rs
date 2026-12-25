//! `busfactory sessions` (#355, phase 1 of #348): list the Claude Code sessions (and the Codex
//! threads, #428) open in other terminals and tap in to one, read-only. The texts come from `busfactory_tap::show`, which builds on
//! `busfactory_trace::view`, so this prints what `/sessions` and `/tap` show and what `busfactory runs
//! inspect` prints for the graph and timeline. `send` (#373) is the one way to reach a Claude Code session:
//! the inbox socket, a keyboard confirmation each time, never a permission answer. `fork` (#429)
//! leaves the session alone and runs a copy of it under the supervisor.

use std::io::{BufRead, IsTerminal, Write};
use std::os::unix::fs::MetadataExt;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, SystemTime};

use busfactory_core::{BusfactoryError, Redactor};
use busfactory_supervisor::cli::{bounded_env, capture, discover, probe};
use busfactory_supervisor::{supervise, Normalizer};
use busfactory_tap::client::{Claude, Client};
use busfactory_tap::codex::Codex;
use busfactory_tap::others::{Kind, Other};
use busfactory_tap::{drivers, hooks, junction, show, tap, transcript, Env};
use busfactory_trace::{AttemptStatus, PayloadPolicy, StoreLimits, TraceStore};
use bytes::Bytes;
use http::{header, Method, Request, Response, StatusCode};
use http_body_util::{BodyExt, Full, Limited};
use hyper::body::Incoming;
use hyper::service::service_fn;
use hyper_util::rt::{TokioIo, TokioTimer};
use serde_json::json;
use tokio_util::sync::CancellationToken;

use crate::cli::{Global, SessionsArgs, SessionsCmd, SessionsHooksCmd};
use crate::signals::{Signal, Signals};

fn usage(s: impl Into<String>) -> BusfactoryError {
    BusfactoryError::Usage(s.into())
}

fn env(g: &Global, config_dir: &Option<PathBuf>) -> Result<Env, BusfactoryError> {
    let config = config_dir
        .clone()
        .or_else(Env::claude_config_from_env)
        .ok_or_else(|| usage("cannot tell where Claude Code keeps its config: set CLAUDE_CONFIG_DIR or pass --config-dir"))?;
    Ok(Env {
        state: g.paths()?.state,
        config,
    })
}

fn codex() -> Option<Codex> {
    Codex::home_from_env().map(|home| Codex { home })
}

pub fn sessions(
    args: &SessionsArgs,
    g: &Global,
    redactor: &Redactor,
) -> Result<u8, BusfactoryError> {
    let mut out = std::io::stdout().lock();
    match args.cmd.as_ref().unwrap_or(&SessionsCmd::List) {
        SessionsCmd::List => {
            let e = env(g, &None)?;
            if g.json {
                let row = |client: &str, s: &agents::Session| {
                    json!({
                        "client": client, "session_id": s.session_id, "ticket_id": s.ticket_id,
                        "name": s.name, "cwd": s.cwd, "kind": s.kind, "state": s.state,
                        "started_ms": s.started_ms, "pid": s.pid,
                        "can_do": if s.socket.is_some() { json!(["watch", "send"]) } else { json!(["watch"]) },
                    })
                };
                let threads = codex().and_then(|c| c.discover()?.ok()).unwrap_or_default();
                let others: Vec<_> = Other::from_env()
                    .iter()
                    .flat_map(|o| {
                        let can = if o.observe().is_some() {
                            "watch"
                        } else {
                            "list"
                        };
                        let list = o.discover().and_then(Result::ok).unwrap_or_default();
                        list.into_iter().map(move |s| {
                            let mut r = row(o.name(), &s);
                            r["can_do"] = json!([can]);
                            r
                        })
                    })
                    .collect();
                // Claude Code missing is an error only when there is nothing else to show.
                let claude = match claude_sessions(&e) {
                    Err(why) if threads.is_empty() && others.is_empty() => return Err(why),
                    other => other.unwrap_or_default(),
                };
                let rows: Vec<_> = claude
                    .iter()
                    .map(|s| {
                        let mut s = s.clone();
                        busfactory_tap::connect::learn_socket(&e, &mut s);
                        let mut r = row("claude", &s);
                        r["missing"] = json!(busfactory_tap::connect::missing(&e, &s, false));
                        r
                    })
                    .chain(threads.iter().map(|s| row("codex", s)))
                    .chain(others)
                    .collect();
                writeln!(out, "{}", serde_json::Value::Array(rows))?;
            } else {
                let text =
                    show::list_with(&e, &agents::run_agents_json, codex().as_ref(), redactor);
                let text = show::others_list(text, &Other::from_env(), redactor).map_err(usage)?;
                out.write_all(text.as_bytes())?;
            }
        }
        SessionsCmd::Tap {
            session,
            follow,
            config_dir,
        } => {
            let e = env(g, config_dir)?;
            let text = show::tap_with(
                &e,
                &agents::run_agents_json,
                codex().as_ref(),
                redactor,
                session,
            )
            .or_else(|why| show::other_tap(&e, &Other::from_env(), redactor, session).ok_or(why))
            .map_err(usage)?;
            out.write_all(text.as_bytes())?;
            if *follow {
                out.flush()?;
                drop(out);
                return follow_session(&e, session, redactor).map(|()| 0);
            }
        }
        SessionsCmd::Send {
            session,
            text,
            config_dir,
        } => {
            let e = env(g, config_dir)?;
            let list = claude_sessions(&e);
            let found = list
                .as_ref()
                .ok()
                .and_then(|l| agents::resolve(l, session).ok());
            // A Codex thread is refused before anything else is asked of the person.
            if found.is_none() {
                if let Some(c) = codex() {
                    let threads = c.discover().and_then(Result::ok).unwrap_or_default();
                    if let Ok(t) = agents::resolve(&threads, session) {
                        if let Some(said) = c.send(&e, t, text, redactor, 0, &mut |_| false) {
                            writeln!(out, "{}", said.map_err(usage)?)?;
                            return Ok(0);
                        }
                    }
                }
            }
            if found.is_none() {
                if let Some((o, _)) = show::find_other(&e, &Other::from_env(), session) {
                    return Err(usage(o.kind.watch_only()));
                }
            }
            let list = list?;
            let mut learned = agents::resolve(&list, session).map_err(usage)?.clone();
            busfactory_tap::connect::learn_socket(&e, &mut learned);
            let s = &learned;
            // No terminal, no send: the confirmation is the consent, and there is no `--yes`.
            if !std::io::stdin().is_terminal() || !std::io::stdout().is_terminal() {
                return Err(usage(
                    "sending needs a terminal for both input and output to confirm at: there is no --yes, and no tty means no send",
                ));
            }
            let now = SystemTime::now()
                .duration_since(SystemTime::UNIX_EPOCH)
                .map_or(0, |d| d.as_millis() as i64);
            let mut confirm = |p: &str| {
                let _ = write!(out, "{p}\nsend it? [y/N] ");
                let _ = out.flush();
                let mut line = String::new();
                std::io::stdin().lock().read_line(&mut line).is_ok()
                    && matches!(line.trim(), "y" | "Y" | "yes")
            };
            let claude = Claude {
                config: &e.config,
                lister: &agents::run_agents_json,
            };
            let said = claude
                .send(&e, s, text, redactor, now, &mut confirm)
                .ok_or_else(|| usage("watch only: claude has no documented way in"))?
                .map_err(usage)?;
            writeln!(out, "{said}")?;
        }
        SessionsCmd::Fork {
            session,
            text,
            config_dir,
        } => {
            let e = env(g, config_dir)?;
            let mut list =
                agents::parse_agents(&agents::run_agents_json().map_err(usage)?).map_err(usage)?;
            agents::merge_local(&mut list, &e.config.join("sessions"));
            let s = agents::resolve(&list, session).map_err(usage)?;
            if !std::io::stdin().is_terminal() || !std::io::stdout().is_terminal() {
                return Err(usage(
                    "forking needs a terminal for both input and output to confirm at: there is no --yes, and no tty means no junction",
                ));
            }
            let set: Vec<(&str, &str)> = config_dir
                .as_deref()
                .and_then(std::path::Path::to_str)
                .map(|d| ("CLAUDE_CONFIG_DIR", d))
                .into_iter()
                .collect();
            let child_env =
                bounded_env(std::env::vars_os(), &[], &set).map_err(|e| usage(e.to_string()))?;
            let rt = tokio::runtime::Builder::new_current_thread()
                .enable_all()
                .build()?;
            // The official CLI from PATH, held to the supervisor's rules, and what it can do.
            let (exe, probed) = rt.block_on(async {
                let path = std::env::var_os("PATH").unwrap_or_default();
                let dirs: Vec<PathBuf> = std::env::split_paths(&path).collect();
                let found = discover(&dirs, "claude", &child_env).await;
                let exe = found
                    .chosen
                    .and_then(|i| found.candidates[i].resolved.clone())
                    .ok_or_else(|| usage("no usable `claude` on PATH"))?;
                let wait = Duration::from_secs(10);
                let version = capture(&exe, &["--version"], &child_env, wait, 4096).await?;
                let help = capture(&exe, &["--help"], &child_env, wait, 1 << 20).await?;
                let probed = probe(
                    &String::from_utf8_lossy(&version),
                    &String::from_utf8_lossy(&help),
                )
                .map_err(|e| usage(e.to_string()))?;
                Ok::<_, BusfactoryError>((exe, probed))
            })?;
            let now = SystemTime::now()
                .duration_since(SystemTime::UNIX_EPOCH)
                .map_or(0, |d| d.as_millis() as i64);
            let mut confirm = |p: &str| {
                let _ = write!(out, "{p}\nstart it? [y/N] ");
                let _ = out.flush();
                let mut line = String::new();
                std::io::stdin().lock().read_line(&mut line).is_ok()
                    && matches!(line.trim(), "y" | "Y" | "yes")
            };
            let (mut launch, attempt) = junction::launch(
                &e,
                s,
                text,
                (exe, &probed, child_env),
                redactor,
                now,
                &mut confirm,
            )
            .map_err(usage)?;
            if cfg!(target_os = "linux") {
                launch.helper = Some("/proc/self/exe".into());
            }
            let run = attempt.journey_id.to_string();
            let dir = g.paths()?.state.join("traces").join(&run);
            let (mut store, _) = TraceStore::open(
                &dir,
                redactor.clone(),
                PayloadPolicy::MetadataOnly,
                StoreLimits::default(),
            )
            .map_err(|e| usage(format!("run {run}: {e}")))?;
            let mut norm = Normalizer::with_ids(attempt, store.ids());
            writeln!(out, "run {run}: started; Ctrl-C stops it")?;
            out.flush()?;
            let outcome = rt.block_on(async {
                let mut signals = Signals::new()?;
                let cancel = CancellationToken::new();
                let work = supervise(launch, &mut norm, &mut store, cancel.clone());
                tokio::pin!(work);
                let done = loop {
                    tokio::select! {
                        done = &mut work => break done,
                        s = signals.recv() => if s == Signal::Stop { cancel.cancel() },
                    }
                };
                done.map_err(|e| usage(e.to_string()))
            })?;
            drop(store);
            let completed = outcome.status == AttemptStatus::Completed;
            writeln!(
                out,
                "run {run}: {}; `busfactory runs inspect {run}` shows it",
                if completed {
                    "completed"
                } else {
                    "did not complete"
                }
            )?;
            let new_session = TraceStore::read(&dir)?
                .0
                .into_iter()
                .filter_map(|ev| ev.native.session_id)
                .find(|id| id != &s.session_id && tap::valid_id(id));
            if let Some(id) = new_session {
                writeln!(
                    out,
                    "the new session is {id}: `claude --resume {id}` opens it"
                )?;
            }
            out.flush()?;
            return Ok(u8::from(!completed));
        }
        SessionsCmd::Hooks(h) => {
            let (cmd, client, config_dir, yes) = match h {
                SessionsHooksCmd::Install {
                    client,
                    config_dir,
                    yes,
                } => (true, client, config_dir, *yes),
                SessionsHooksCmd::Uninstall {
                    client,
                    config_dir,
                    yes,
                } => (false, client, config_dir, *yes),
            };
            // `--config-dir` is the client's own config directory.
            let (e, observe) = match client.as_str() {
                "claude" => {
                    let e = env(g, config_dir)?;
                    let claude = Claude {
                        config: &e.config,
                        lister: &agents::run_agents_json,
                    };
                    let observe = claude.observe();
                    (e, observe)
                }
                "codex" => {
                    let home = config_dir.clone().or_else(Codex::home_from_env).ok_or_else(
                        || usage("cannot tell where Codex keeps its config: set CODEX_HOME or pass --config-dir"),
                    )?;
                    let e = Env {
                        state: g.paths()?.state,
                        config: home.clone(),
                    };
                    (e, Codex { home }.observe())
                }
                other => {
                    let none = || {
                        usage(format!(
                            "client {}: hooks exist for `claude`, `codex`, `gemini` and `kimi`",
                            busfactory_trace::view::clean(other, 40)
                        ))
                    };
                    let kind = [Kind::Gemini, Kind::Kimi]
                        .into_iter()
                        .find(|k| k.name() == other)
                        .ok_or_else(none)?;
                    let home = config_dir.clone().or_else(|| kind.home()).ok_or_else(|| {
                        usage("cannot tell where the client keeps its config: pass --config-dir")
                    })?;
                    let e = Env {
                        state: g.paths()?.state,
                        config: home.clone(),
                    };
                    let o = Other {
                        kind,
                        home,
                        run: |_, _| Err("hooks need no list".into()),
                    };
                    (e, o.observe())
                }
            };
            let observe = observe.ok_or_else(|| usage("nothing to watch for this client"))?;
            let path = observe.hooks_file;
            let ep = hooks::Endpoint::load_or_create(&e.state).map_err(usage)?;
            // The script holds no secret, so it is written before the diff names it; the
            // settings change only after the yes.
            let command = if cmd {
                Some(hooks::command_for(
                    &hooks::install_files(&e.state, &ep).map_err(usage)?,
                ))
            } else {
                None
            };
            let mut confirm = |diff: &str| {
                let _ = writeln!(out, "change to {}:\n{diff}", path.display());
                if yes {
                    return true;
                }
                let _ = write!(out, "write it? [y/N] ");
                let _ = out.flush();
                let mut line = String::new();
                std::io::stdin().lock().read_line(&mut line).is_ok()
                    && matches!(line.trim(), "y" | "Y" | "yes")
            };
            match hooks::apply(&path, command.as_deref(), observe.events, &mut confirm).map_err(usage)? {
                hooks::Outcome::Changed if cmd && client == "codex" => writeln!(
                    out,
                    "hooks installed (command hooks running a script in busfactory's state directory; the token is in a 0600 file next to it, not in your hooks file). Codex skips them until you trust them with `/hooks`. If busfactory is not listening, the script gives up at once (one second at most) and prints nothing. `busfactory sessions hooks uninstall --client codex` takes them out."
                )?,
                hooks::Outcome::Changed if cmd && client != "claude" => writeln!(
                    out,
                    "hooks installed (command hooks running a script in busfactory's state directory; the token is in a 0600 file next to it, not in your {client} config). If busfactory is not listening, the script gives up at once (one second at most) and prints nothing. `busfactory sessions hooks uninstall --client {client}` takes them out."
                )?,
                hooks::Outcome::Changed if cmd => writeln!(
                    out,
                    "hooks installed (command hooks running a script in busfactory's state directory; the token is in a 0600 file next to it, not in your settings). Claude Code reloads hook edits into sessions that are already open, so they start posting to busfactory; if busfactory is not listening, the script gives up at once (one second at most) and prints nothing. `busfactory sessions hooks uninstall --client claude` takes them out."
                )?,
                hooks::Outcome::Changed => {
                    // Whoever still holds the old token can post nothing more.
                    ep.rotate(&e.state).map_err(usage)?;
                    writeln!(out, "hooks removed, and the receiver's token rotated.")?
                }
                hooks::Outcome::Declined => writeln!(out, "nothing written.")?,
                hooks::Outcome::Unchanged => writeln!(out, "nothing to change.")?,
            }
        }
        SessionsCmd::AllowTranscripts { client, revoke } => {
            if client != "claude" {
                return Err(usage(format!(
                    "client {}: transcripts are read for `claude` only",
                    busfactory_trace::view::clean(client, 40)
                )));
            }
            let e = env(g, &None)?;
            transcript::set_allowed(&e.state, !revoke).map_err(usage)?;
            if *revoke {
                writeln!(out, "transcripts: off for claude.")?;
            } else {
                writeln!(
                    out,
                    "transcripts: on for claude. `busfactory sessions tap` may read the end of a session's transcript: read-only, redacted before it is shown, never copied into the store, never sent anywhere. Revoke with --revoke."
                )?;
            }
        }
    }
    out.flush()?;
    Ok(0)
}

fn claude_sessions(e: &Env) -> Result<Vec<agents::Session>, BusfactoryError> {
    Claude {
        config: &e.config,
        lister: &agents::run_agents_json,
    }
    .discover()
    .unwrap_or_else(|| Ok(Vec::new()))
    .map_err(usage)
}

/// Listens for the hook events of every session on the install's owner-only unix socket, records the
/// tapped one's, and prints the tap text again (at most twice a second) when it changed.
fn follow_session(e: &Env, arg: &str, redactor: &Redactor) -> Result<(), BusfactoryError> {
    let claude = claude_sessions(e);
    let live = claude
        .as_ref()
        .ok()
        .and_then(|l| agents::resolve(l, arg).ok())
        .map(|s| s.session_id.clone());
    // Not a Claude Code session: a Codex thread by that name, or one tapped before.
    let codex_root = e.state.join("taps").join("codex");
    let mut threads = None;
    let mut codex_id = None;
    if live.is_none() {
        threads = codex().and_then(|c| c.discover()?.ok());
        codex_id = threads
            .as_deref()
            .and_then(|l| agents::resolve(l, arg).ok())
            .map(|s| s.session_id.clone())
            .or_else(|| {
                (tap::valid_id(arg) && codex_root.join(arg).is_dir()).then(|| arg.to_owned())
            });
    }
    let is_codex = codex_id.is_some();
    // Neither: a session of one of the other clients (#348).
    let others = Other::from_env();
    let other = (live.is_none() && !is_codex)
        .then(|| show::find_other(e, &others, arg))
        .flatten();
    let list = if is_codex || other.is_some() {
        Vec::new()
    } else {
        claude?
    };
    let root = match &other {
        Some((o, _)) => e.state.join("taps").join(o.name()),
        None if is_codex => codex_root,
        None => e.taps(),
    };
    let id = codex_id
        .or_else(|| other.as_ref().map(|(_, s)| s.session_id.clone()))
        .or(live)
        .unwrap_or_else(|| arg.to_owned());
    let ep = hooks::Endpoint::load_or_create(&e.state).map_err(usage)?;
    let sock = hooks::socket_path(&e.state, &hooks::default_short()).map_err(usage)?;
    let bound = hooks::bind_socket(&sock).map_err(usage)?;
    bound.set_nonblocking(true)?;
    let ours = std::fs::metadata(&sock)?.uid();
    let tapper = Arc::new(Mutex::new(
        tap::Tap::open(&root, &id, redactor).map_err(usage)?,
    ));
    let dirty = Arc::new(AtomicBool::new(false));
    let rt = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()?;
    rt.block_on(async {
        let listener = tokio::net::UnixListener::from_std(bound)?;
        eprintln!("listening on {} (owner-only unix socket) for hook events of session {}; Ctrl-C stops", sock.display(), busfactory_trace::view::clean(&id, 64));
        let mut tick = tokio::time::interval(Duration::from_millis(500));
        // At most 16 connections at once; a client that is slow to send its headers, its body or
        // anything at all is cut off, so one local process cannot hold the receiver.
        let slots = Arc::new(tokio::sync::Semaphore::new(16));
        loop {
            tokio::select! {
                _ = tick.tick() => {
                    if dirty.swap(false, Ordering::Relaxed) {
                        let cached = serde_json::to_vec(&list_json(&list)).unwrap_or_default();
                        let text = if let Some((o, s)) = &other {
                            Ok(show::other_text(e, o, s.clone(), redactor))
                        } else if is_codex {
                            show::codex_tap(e, threads.as_deref(), redactor, &id)
                                .ok_or_else(|| "the tap run is gone".to_owned())
                        } else {
                            show::tap(e, &|| Ok(cached.clone()), redactor, &id)
                        };
                        match text {
                            Ok(t) => println!("\n--- {} ---\n{t}", busfactory_core::persist::time::rfc3339(SystemTime::now())),
                            Err(err) => eprintln!("{err}"),
                        }
                    }
                }
                conn = listener.accept() => {
                    let Ok((stream, _)) = conn else { continue };
                    // Same user only: the socket is 0600 in a 0700 directory, and the peer is checked too.
                    if stream.peer_cred().map_or(true, |c| c.uid() != ours) { continue; }
                    let Ok(slot) = slots.clone().try_acquire_owned() else { continue };
                    let (ep, tapper, dirty) = (ep.clone(), tapper.clone(), dirty.clone());
                    tokio::spawn(async move {
                        let svc = service_fn(move |req| receive(req, ep.clone(), tapper.clone(), dirty.clone()));
                        let conn = hyper::server::conn::http1::Builder::new()
                            .timer(TokioTimer::new())
                            .header_read_timeout(Duration::from_secs(2))
                            .serve_connection(TokioIo::new(stream), svc);
                        let _ = tokio::time::timeout(Duration::from_secs(10), conn).await;
                        drop(slot);
                    });
                }
            }
        }
    })
}

/// The list as `claude agents --json` printed it, for re-rendering without asking again.
fn list_json(list: &[agents::Session]) -> serde_json::Value {
    serde_json::Value::Array(
        list.iter()
            .map(|s| json!({"sessionId": s.session_id, "id": s.ticket_id, "name": s.name, "cwd": s.cwd, "kind": s.kind, "startedAt": s.started_ms, "state": s.state, "pid": s.pid}))
            .collect(),
    )
}

/// One hook POST. Only the right method, path, `Host` and token get past; the body is capped at
/// 1 MiB; an event of another session is answered 200 and dropped. The answer never carries a
/// decision, so a hook of busfactory's can neither allow nor deny anything.
async fn receive(
    req: Request<Incoming>,
    ep: hooks::Endpoint,
    tapper: Arc<Mutex<tap::Tap>>,
    dirty: Arc<AtomicBool>,
) -> Result<Response<Full<Bytes>>, std::convert::Infallible> {
    let reply = |s: StatusCode| {
        Ok(Response::builder()
            .status(s)
            .body(Full::new(Bytes::new()))
            .unwrap_or_default())
    };
    let host_ok = req
        .headers()
        .get(header::HOST)
        .and_then(|h| h.to_str().ok())
        .is_some_and(|h| h == "localhost");
    let routed = req.method() == Method::POST && req.uri().path() == hooks::HOOK_PATH && host_ok;
    let auth = req
        .headers()
        .get(header::AUTHORIZATION)
        .and_then(|h| h.to_str().ok())
        .map(str::to_owned);
    let authorised = hooks::accepts(&ep, auth.as_deref());
    // The body is read (1 MiB, two seconds at most) even when the request is refused, so the
    // client gets the answer instead of a reset; only a routed, authorised body is used.
    let body = tokio::time::timeout(
        Duration::from_secs(2),
        Limited::new(req.into_body(), 1 << 20).collect(),
    )
    .await;
    if !routed {
        return reply(StatusCode::NOT_FOUND);
    }
    if !authorised {
        return reply(StatusCode::UNAUTHORIZED);
    }
    let Ok(Ok(body)) = body else {
        return reply(StatusCode::REQUEST_TIMEOUT);
    };
    let body = body.to_bytes();
    if let Ok(mut t) = tapper.lock() {
        if t.ingest(&body, SystemTime::now()).is_ok_and(|n| n > 0) {
            dirty.store(true, Ordering::Relaxed);
        }
    }
    reply(StatusCode::OK)
}
