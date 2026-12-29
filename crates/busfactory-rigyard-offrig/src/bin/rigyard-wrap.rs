#![forbid(unsafe_code)]

use std::io::{BufRead, BufReader, Read, Write};
use std::os::unix::process::{CommandExt, ExitStatusExt};
use std::path::{Path, PathBuf};
use std::process::{Command, ExitCode, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, RecvTimeoutError};
use std::sync::Arc;
use std::thread;
use std::time::{Duration, Instant};

use busfactory_rigyard_offrig::dispatch::{clean_env, Pin, Unsupported};
use busfactory_rigyard_offrig::guard;
use busfactory_rigyard_offrig::lifecycle::{
    judge, probe_answer, ChildEnd, Event, ProbeAnswer, Seen, Terminal,
};
use busfactory_rigyard_offrig::now_ms;
use busfactory_rigyard_offrig::store::{Error, StartTicket, Store};
use nix::sys::signal::{kill, killpg, Signal};
use nix::unistd::Pid;
use serde_json::{json, Value};
use uuid::Uuid;

fn opt<'a>(flags: &'a [String], name: &str) -> Option<&'a str> {
    flags
        .iter()
        .position(|flag| flag == name)
        .and_then(|at| flags.get(at + 1))
        .map(String::as_str)
}

fn attempt_of(flags: &[String]) -> Option<Uuid> {
    opt(flags, "--attempt")?.parse().ok()
}

fn refuse(store: &mut Store, attempt_id: Uuid, name: &str, reason: &str) -> ExitCode {
    let message = format!("rejected before launch: {name} ({reason})");
    let _ = store.reject_before_launch(attempt_id, now_ms(), &message);
    eprintln!("{message}");
    ExitCode::from(64)
}

fn on_line(line: &str, seen: &mut Seen, store: &mut Store, attempt_id: Uuid) {
    let _ = writeln!(std::io::stdout(), "{line}");
    let _ = std::io::stdout().flush();
    let Ok(event) = serde_json::from_str::<Value>(line) else {
        return;
    };
    let now = now_ms();
    match event["type"].as_str() {
        Some("run_start") => {
            seen.run_start = true;
            let _ = store.observe(attempt_id, Event::RunStart, now);
        }
        Some("run_complete") => {
            seen.terminal = Some(Terminal::RunComplete {
                exit_code: event["exit_code"]
                    .as_i64()
                    .and_then(|code| i32::try_from(code).ok()),
                signal: event["signal"]
                    .as_i64()
                    .and_then(|signal| i32::try_from(signal).ok()),
                error_code: event["error"]["code"].as_str().map(String::from),
            });
        }
        Some("error") => {
            seen.terminal = Some(Terminal::Error {
                code: event["error"]["code"].as_str().unwrap_or("unknown").into(),
            });
        }
        Some(_) => {
            let _ = store.observe(attempt_id, Event::Output, now);
        }
        None => {}
    }
}

struct Strict {
    rig: String,
    pin: Pin,
    cwd: PathBuf,
}

fn run(args: &[String], strict: bool) -> ExitCode {
    let Some(split) = args.iter().position(|arg| arg == "--") else {
        eprintln!("usage: rigyard-wrap run --store DIR --attempt ID --generation N [--heartbeat-ms N] [--grace-ms N] [--deadline-ms N] -- PROGRAM ARGS");
        return ExitCode::from(64);
    };
    let (flags, command) = (&args[..split], &args[split + 1..]);
    let (Some(dir), Some(attempt_id), Some(generation), Some((program, offrig_args))) = (
        opt(flags, "--store"),
        attempt_of(flags),
        opt(flags, "--generation").and_then(|g| g.parse::<u64>().ok()),
        command.split_first(),
    ) else {
        eprintln!(
            "usage: rigyard-wrap run --store DIR --attempt ID --generation N -- PROGRAM ARGS"
        );
        return ExitCode::from(64);
    };
    let strict = if strict {
        let (Some(rig), Some(sha256), Some(version), Some(cwd)) = (
            opt(flags, "--rig"),
            opt(flags, "--pin-sha256"),
            opt(flags, "--pin-version"),
            opt(flags, "--cwd"),
        ) else {
            eprintln!(
                "usage: rigyard-wrap dispatch needs --rig, --pin-sha256, --pin-version and --cwd"
            );
            return ExitCode::from(64);
        };
        Some(Strict {
            rig: rig.into(),
            pin: Pin {
                version: version.into(),
                sha256: sha256.into(),
            },
            cwd: cwd.into(),
        })
    } else {
        None
    };
    let number = |name: &str| opt(flags, name).and_then(|v| v.parse::<u64>().ok());
    let heartbeat = Duration::from_millis(number("--heartbeat-ms").unwrap_or(1000));
    let grace = Duration::from_millis(number("--grace-ms").unwrap_or(3000));
    let deadline = number("--deadline-ms").map(Duration::from_millis);

    let mut store = match Store::open(Path::new(dir)) {
        Ok(store) => store,
        Err(e) => {
            eprintln!("store: {e}");
            return ExitCode::from(70);
        }
    };
    let ticket = StartTicket {
        attempt_id,
        generation,
    };
    if let Err(e) = store.claim(&ticket, std::process::id(), now_ms()) {
        match e {
            Error::Refused(refusal) => eprintln!("refused: {}", refusal.name()),
            other => eprintln!("claim: {other}"),
        }
        return ExitCode::from(65);
    }
    if let Err(rejection) = guard::vet(offrig_args, attempt_id) {
        return refuse(&mut store, attempt_id, rejection.name(), rejection.reason());
    }
    if let Some(strict) = &strict {
        let split = offrig_args
            .iter()
            .position(|arg| arg == "--")
            .unwrap_or(offrig_args.len());
        let named: Vec<&str> = offrig_args[..split]
            .windows(2)
            .filter(|pair| pair[0] == "--rig")
            .map(|pair| pair[1].as_str())
            .collect();
        let intended = store
            .journal
            .attempt(attempt_id)
            .map(|attempt| attempt.intent.target.name);
        if named != [strict.rig.as_str()] || intended.ok().as_deref() != Some(strict.rig.as_str()) {
            let reason = Unsupported::RigMismatch;
            return refuse(&mut store, attempt_id, reason.name(), reason.reason());
        }
        if let Err(reason) = strict.pin.verify(Path::new(program)) {
            return refuse(&mut store, attempt_id, reason.name(), reason.reason());
        }
    }

    let mut term_flags = Vec::new();
    for signal in [
        signal_hook::consts::SIGTERM,
        signal_hook::consts::SIGINT,
        signal_hook::consts::SIGHUP,
    ] {
        let flag = Arc::new(AtomicBool::new(false));
        if signal_hook::flag::register(signal, Arc::clone(&flag)).is_ok() {
            term_flags.push(flag);
        }
    }

    let mut command = Command::new(program);
    command
        .args(offrig_args)
        .process_group(0)
        .stdin(Stdio::null())
        .stdout(Stdio::piped());
    if let Some(strict) = &strict {
        command
            .current_dir(&strict.cwd)
            .env_clear()
            .envs(clean_env());
    }
    let spawned = command.spawn();
    let mut child = match spawned {
        Ok(child) => child,
        Err(e) => {
            let message = format!("the client could not be started: {e}");
            let _ = store.reject_before_launch(attempt_id, now_ms(), &message);
            eprintln!("{message}");
            return ExitCode::from(70);
        }
    };
    let client = Pid::from_raw(i32::try_from(child.id()).unwrap_or(i32::MAX));
    if let Err(e) = store.record_spawn(attempt_id, child.id(), now_ms()) {
        let _ = killpg(client, Signal::SIGKILL);
        let _ = child.wait();
        eprintln!("record_spawn: {e}");
        return ExitCode::from(70);
    }

    let stdout = child.stdout.take().map(BufReader::new);
    let (sender, receiver) = mpsc::channel::<String>();
    if let Some(reader) = stdout {
        thread::spawn(move || {
            for line in reader.lines().map_while(Result::ok) {
                if sender.send(line).is_err() {
                    break;
                }
            }
        });
    }

    let mut seen = Seen {
        run_start: false,
        terminal: None,
        child: ChildEnd::Exited(0),
        cancel_requested: false,
        deadline_kill: false,
    };
    let began = Instant::now();
    let mut last_tick = Instant::now();
    let mut cancel_at: Option<Instant> = None;
    let mut hard = false;
    let status = loop {
        match receiver.recv_timeout(Duration::from_millis(20)) {
            Ok(line) => on_line(&line, &mut seen, &mut store, attempt_id),
            Err(RecvTimeoutError::Timeout) => {}
            Err(RecvTimeoutError::Disconnected) => thread::sleep(Duration::from_millis(20)),
        }
        if let Ok(Some(status)) = child.try_wait() {
            break status;
        }
        if last_tick.elapsed() >= heartbeat {
            last_tick = Instant::now();
            let _ = store.observe(attempt_id, Event::Tick, now_ms());
        }
        let asked = term_flags.iter().any(|flag| flag.load(Ordering::SeqCst));
        let late = deadline.is_some_and(|limit| began.elapsed() >= limit);
        if cancel_at.is_none() && (asked || late) {
            seen.cancel_requested = true;
            seen.deadline_kill = !asked;
            let _ = store.observe(attempt_id, Event::Cancel { deadline: !asked }, now_ms());
            let _ = kill(client, Signal::SIGTERM);
            cancel_at = Some(Instant::now());
        }
        if let Some(at) = cancel_at {
            if !hard && at.elapsed() >= grace {
                hard = true;
                let _ = killpg(client, Signal::SIGKILL);
            }
        }
    };
    while let Ok(line) = receiver.recv_timeout(Duration::from_millis(200)) {
        on_line(&line, &mut seen, &mut store, attempt_id);
    }
    seen.child = match status.code() {
        Some(code) => ChildEnd::Exited(code),
        None => ChildEnd::Signaled(status.signal().unwrap_or(0)),
    };
    let outcome = judge(&seen);
    let class = outcome.class;
    match store.settle(attempt_id, now_ms(), outcome) {
        Ok(_) => {}
        Err(e) => {
            eprintln!("settle: {e}");
            return ExitCode::from(70);
        }
    }
    use busfactory_rigyard_journal::schema::OutcomeClass as C;
    ExitCode::from(match class {
        C::Succeeded => 0,
        C::Cancelled => 11,
        C::Unknown => 12,
        _ => 10,
    })
}

fn by_id(
    args: &[String],
    body: impl FnOnce(&mut Store, Uuid, &[String]) -> Result<Value, Error>,
) -> ExitCode {
    let (Some(dir), Some(attempt_id)) = (opt(args, "--store"), attempt_of(args)) else {
        eprintln!("usage: rigyard-wrap status|kill|reconcile --store DIR --attempt ID");
        return ExitCode::from(64);
    };
    let outcome =
        Store::open(Path::new(dir)).and_then(|mut store| body(&mut store, attempt_id, args));
    match outcome {
        Ok(value) => {
            println!("{value}");
            ExitCode::SUCCESS
        }
        Err(e) => {
            eprintln!("{e}");
            ExitCode::from(1)
        }
    }
}

fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let Some((command, rest)) = args.split_first() else {
        eprintln!("usage: rigyard-wrap run|status|kill|reconcile|recover");
        return ExitCode::from(64);
    };
    let to_json = |e: serde_json::Error| Error::Os(e.to_string());
    match command.as_str() {
        "run" => run(rest, false),
        "dispatch" => run(rest, true),
        "status" => by_id(rest, |store, id, _| {
            serde_json::to_value(store.status(id)?).map_err(to_json)
        }),
        "kill" => by_id(rest, |store, id, _| {
            serde_json::to_value(store.kill(id, now_ms())?).map_err(to_json)
        }),
        "reconcile" => by_id(rest, |store, id, flags| {
            let mut listing = String::new();
            std::io::stdin()
                .read_to_string(&mut listing)
                .map_err(|e| Error::Os(e.to_string()))?;
            let answer = if flags.iter().any(|flag| flag == "--unreachable") {
                ProbeAnswer::Unreachable
            } else {
                probe_answer(&listing, id)
            };
            let state = store.reconcile(id, answer, now_ms())?;
            Ok(json!({"answer": answer, "state": state}))
        }),
        "recover" => {
            let Some(dir) = opt(rest, "--store") else {
                eprintln!("usage: rigyard-wrap recover --store DIR --stale-ms N");
                return ExitCode::from(64);
            };
            let stale = opt(rest, "--stale-ms")
                .and_then(|v| v.parse().ok())
                .unwrap_or(10_000);
            match Store::open(Path::new(dir))
                .and_then(|mut store| store.reconcile_lost(now_ms(), stale))
            {
                Ok(ids) => {
                    println!("{}", json!({"closed": ids}));
                    ExitCode::SUCCESS
                }
                Err(e) => {
                    eprintln!("{e}");
                    ExitCode::from(1)
                }
            }
        }
        other => {
            eprintln!("unknown command {other}");
            ExitCode::from(64)
        }
    }
}
