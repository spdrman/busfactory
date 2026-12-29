use std::env;
use std::fs::{self, OpenOptions};
use std::io::{self, Read, Write};
use std::os::unix::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::{self, Command, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::thread;
use std::time::{Duration, Instant};

use serde_json::{json, Value};

fn pause(ms: u64) {
    thread::sleep(Duration::from_millis(ms));
}

fn knob(name: &str, default: u64) -> u64 {
    env::var(name)
        .ok()
        .and_then(|value| value.parse().ok())
        .unwrap_or(default)
}

fn emit(event: Value) {
    let mut out = io::stdout().lock();
    if writeln!(out, "{event}").and_then(|()| out.flush()).is_err() {
        process::exit(141);
    }
}

fn fail(report: &str, code: &str) -> ! {
    let event = json!({
        "type": "error",
        "schema_version": 1,
        "exit_code": 125,
        "rig": "ry09-rig",
        "error": {"code": code, "message": "simulated transport loss"}
    });
    emit(event.clone());
    let _ = fs::write(report, format!("{event}\n"));
    process::exit(125)
}

fn finish(far: &Path, marker: &str, killed: bool, exit: u64) -> ! {
    if !killed {
        let mut file = OpenOptions::new()
            .create(true)
            .append(true)
            .open(far.join("side-effects.txt"))
            .unwrap();
        file.write_all(format!("{marker}\n").as_bytes()).unwrap();
    }
    let verdict = if killed {
        "killed".to_string()
    } else {
        format!("exit={exit}")
    };
    let temporary = far.join("done").join(format!("{marker}.tmp"));
    fs::write(&temporary, verdict).unwrap();
    fs::rename(&temporary, far.join("done").join(marker)).unwrap();
    let _ = fs::remove_file(far.join("procs").join(marker));
    process::exit(0)
}

fn remote(far: &Path) {
    let marker = env::var("RY09_MARKER").unwrap();
    let run = Duration::from_millis(knob("RY09_RUN_MS", 300));
    let exit = knob("RY09_EXIT", 0);
    let ignores = env::var("RY09_FAR_IGNORES_KILL").is_ok_and(|value| value == "1");
    let kill_delay = Duration::from_millis(knob("RY09_KILL_DELAY_MS", 0));
    fs::write(far.join("procs").join(&marker), process::id().to_string()).unwrap();
    let disconnected = Arc::new(AtomicBool::new(false));
    let watcher = Arc::clone(&disconnected);
    thread::spawn(move || {
        let mut buffer = [0u8; 64];
        let mut stdin = io::stdin();
        while matches!(stdin.read(&mut buffer), Ok(read) if read > 0) {}
        watcher.store(true, Ordering::SeqCst);
    });
    let started = Instant::now();
    let mut stopping: Option<Instant> = None;
    loop {
        let partitioned = far.join(format!("partition-{marker}")).exists();
        if started.elapsed() >= run {
            finish(far, &marker, false, exit);
        }
        let asked =
            disconnected.load(Ordering::SeqCst) || far.join(format!("term-{marker}")).exists();
        if !ignores && !partitioned && stopping.is_none() && asked {
            stopping = Some(Instant::now());
        }
        if stopping.is_some_and(|at| at.elapsed() >= kill_delay) {
            finish(far, &marker, true, exit);
        }
        pause(10);
    }
}

fn client(args: &[String]) {
    let mut report = None;
    let mut marker = None;
    let mut it = args.iter();
    while let Some(arg) = it.next() {
        match arg.as_str() {
            "--report-file" => report = it.next().cloned(),
            "-e" => {
                if let Some(value) = it
                    .next()
                    .and_then(|pair| pair.strip_prefix("RIGYARD_ATTEMPT_ID="))
                {
                    marker = Some(value.to_string());
                }
            }
            "--" => break,
            _ => {}
        }
    }
    let (Some(report), Some(marker)) = (report, marker) else {
        eprintln!("fake offrig: report file and marker are required");
        process::exit(125);
    };
    let far = PathBuf::from(env::var("RY09_FAR").unwrap());
    let holds: Vec<String> = env::var("RY09_HOLD")
        .unwrap_or_default()
        .split(',')
        .map(str::to_string)
        .collect();
    let hold = |phase: &str| {
        if holds.iter().any(|held| held == phase) {
            let _ = fs::write(far.join("reached").join(format!("{phase}-{marker}")), "");
            while !far.join("go").join(format!("{phase}-{marker}")).exists() {
                pause(10);
            }
        }
    };
    let term = Arc::new(AtomicBool::new(false));
    signal_hook::flag::register(signal_hook::consts::SIGTERM, Arc::clone(&term)).unwrap();

    hold("before_send");
    let mut far_end = Command::new(env::current_exe().unwrap())
        .arg("remote")
        .arg(&far)
        .env("RY09_MARKER", &marker)
        .process_group(0)
        .stdin(Stdio::piped())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .unwrap();
    let _connection = far_end.stdin.take();
    let procs = far.join("procs").join(&marker);
    let give_up = Instant::now() + Duration::from_secs(5);
    while !procs.exists() && Instant::now() < give_up {
        pause(5);
    }
    hold("sent");
    emit(
        json!({"type": "sync_complete", "schema_version": 1, "rig": "ry09-rig", "sandbox": "fake"}),
    );
    emit(
        json!({"type": "run_start", "schema_version": 1, "run_id": 1, "rig": "ry09-rig", "sandbox": "fake"}),
    );
    hold("running");

    let alive = Duration::from_millis(knob("RY09_ALIVE_MS", 45_000));
    let partition = far.join(format!("partition-{marker}"));
    let done = far.join("done").join(&marker);
    let mut silent_since: Option<Instant> = None;
    let mut termed = false;
    let mut ticks = 0u32;
    loop {
        if partition.exists() {
            let since = *silent_since.get_or_insert_with(Instant::now);
            if since.elapsed() >= alive {
                fail(&report, "transport_error");
            }
        } else {
            silent_since = None;
            if done.exists() {
                break;
            }
        }
        if term.load(Ordering::SeqCst) && !termed {
            termed = true;
            let _ = fs::write(far.join(format!("term-{marker}")), "");
        }
        ticks += 1;
        if ticks.is_multiple_of(5) {
            emit(json!({"type": "stdout", "data": format!("tick {ticks}\n")}));
        }
        pause(20);
    }
    hold("finishing");
    if env::var("RY09_FAULT").is_ok_and(|value| value == "lose_ack") {
        fail(&report, "transport_error");
    }
    let verdict = fs::read_to_string(&done).unwrap();
    let (code, signal) = match verdict.strip_prefix("exit=") {
        Some(number) => (Some(number.trim().parse::<i32>().unwrap()), None),
        None => (None, Some(15)),
    };
    let event = json!({
        "type": "run_complete",
        "schema_version": 1,
        "exit_code": code,
        "signal": signal,
        "rig": "ry09-rig",
        "sandbox": "fake",
        "error": null
    });
    emit(event.clone());
    fs::write(&report, format!("{event}\n")).unwrap();
    hold("after_complete");
    process::exit(code.unwrap_or(143));
}

fn main() {
    let args: Vec<String> = env::args().skip(1).collect();
    if args.first().map(String::as_str) == Some("remote") {
        remote(Path::new(&args[1]));
    } else {
        client(&args);
    }
}
