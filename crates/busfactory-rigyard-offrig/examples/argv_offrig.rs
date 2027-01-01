use std::env;
use std::fs::{self, File, OpenOptions};
use std::io::{self, Read, Write};
use std::os::unix::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::{self, Command, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc;
use std::sync::Arc;
use std::thread;
use std::time::{Duration, Instant};

use nix::sys::signal::{kill, Signal};
use nix::unistd::{getpgrp, getpid, getppid};
use serde_json::{json, Value};

fn here() -> PathBuf {
    env::current_exe().unwrap().parent().unwrap().to_path_buf()
}

fn pause(ms: u64) {
    thread::sleep(Duration::from_millis(ms));
}

fn record(entry: Value) {
    let mut file = OpenOptions::new()
        .create(true)
        .append(true)
        .open(here().join("invocations.ndjson"))
        .unwrap();
    file.write_all(format!("{entry}\n").as_bytes()).unwrap();
}

fn emit(event: Value) {
    let mut out = io::stdout().lock();
    if writeln!(out, "{event}").and_then(|()| out.flush()).is_err() {
        process::exit(141);
    }
}

fn stdin_state() -> &'static str {
    let (sender, receiver) = mpsc::channel();
    thread::spawn(move || {
        let mut byte = [0u8; 1];
        let _ = sender.send(io::stdin().read(&mut byte).unwrap_or(0));
    });
    match receiver.recv_timeout(Duration::from_millis(300)) {
        Ok(0) => "eof",
        _ => "open",
    }
}

fn copy_tree(from: &Path, to: &Path) {
    fs::create_dir_all(to).unwrap();
    for item in fs::read_dir(from).unwrap().flatten() {
        let source = item.path();
        let target = to.join(item.file_name());
        let kind = fs::symlink_metadata(&source).unwrap().file_type();
        if kind.is_dir() {
            copy_tree(&source, &target);
        } else if kind.is_symlink() {
            std::os::unix::fs::symlink(fs::read_link(&source).unwrap(), &target).unwrap();
        } else {
            fs::copy(&source, &target).unwrap();
        }
    }
}

fn leave_offrig_stage() {
    let stage = env::current_dir()
        .unwrap()
        .join(format!(".offrig-writeback-stage.{}.1", getpid().as_raw()));
    fs::create_dir_all(&stage).unwrap();
    fs::write(stage.join("part"), "half a file").unwrap();
}

fn rig_line(rig: &str) -> Option<Vec<String>> {
    fs::read_to_string(here().join("rigs"))
        .unwrap_or_default()
        .lines()
        .map(|line| {
            line.split_whitespace()
                .map(String::from)
                .collect::<Vec<_>>()
        })
        .find(|words| words.first().is_some_and(|name| name == rig))
}

fn fail(report: &str, rig: &str, code: &str) -> ! {
    let event = json!({
        "type": "error",
        "schema_version": 1,
        "exit_code": 125,
        "rig": rig,
        "sandbox": null,
        "error": {"code": code, "message": "simulated"}
    });
    emit(event.clone());
    let _ = fs::write(report, format!("{event}\n"));
    process::exit(125)
}

fn remote(far: &Path, attempt: &str, rig: &str, token: &str, run_ms: u64) -> ! {
    fs::create_dir_all(far.join("procs")).unwrap();
    fs::create_dir_all(far.join("done")).unwrap();
    fs::write(far.join("procs").join(attempt), process::id().to_string()).unwrap();
    let dropped = Arc::new(AtomicBool::new(false));
    let watcher = Arc::clone(&dropped);
    thread::spawn(move || {
        let mut buffer = [0u8; 64];
        while matches!(io::stdin().read(&mut buffer), Ok(read) if read > 0) {}
        watcher.store(true, Ordering::SeqCst);
    });
    let began = Instant::now();
    loop {
        if dropped.load(Ordering::SeqCst) && !far.join(format!("detached-{attempt}")).exists() {
            let _ = fs::remove_file(far.join("procs").join(attempt));
            fs::write(far.join("done").join(attempt), "killed").unwrap();
            process::exit(0);
        }
        if began.elapsed() >= Duration::from_millis(run_ms) {
            let mut file = OpenOptions::new()
                .create(true)
                .append(true)
                .open(far.join("side-effects.txt"))
                .unwrap();
            file.write_all(format!("attempt={attempt} rig={rig} token={token}\n").as_bytes())
                .unwrap();
            let _ = fs::remove_file(far.join("procs").join(attempt));
            fs::write(far.join("done").join(attempt), "ran").unwrap();
            process::exit(0);
        }
        pause(10);
    }
}

fn client(args: &[String]) {
    let mut report = None;
    let mut rig = None;
    let mut marker = None;
    let mut names = Vec::new();
    let mut telemetry = None;
    let mut it = args.iter();
    let mut command: Vec<String> = Vec::new();
    while let Some(arg) = it.next() {
        match arg.as_str() {
            "--rig" => rig = it.next().cloned(),
            "--report-file" => report = it.next().cloned(),
            "-e" => {
                if let Some(pair) = it.next() {
                    if let Some(value) = pair.strip_prefix("RIGYARD_ATTEMPT_ID=") {
                        marker = Some(value.to_string());
                    }
                }
            }
            "--" => {
                command = it.cloned().collect();
                break;
            }
            _ => {}
        }
    }
    for (name, value) in env::vars() {
        if name == "OFFRIG_NO_TELEMETRY" {
            telemetry = Some(value);
        }
        names.push(name);
    }
    names.sort();
    record(json!({
        "kind": "run",
        "argv": args,
        "cwd": env::current_dir().unwrap(),
        "env_names": names,
        "no_telemetry": telemetry,
        "pid": getpid().as_raw(),
        "pgid": getpgrp().as_raw(),
        "ppid": getppid().as_raw(),
        "stdin": stdin_state(),
    }));
    let (Some(report), Some(rig), Some(marker)) = (report, rig, marker) else {
        process::exit(125);
    };
    if command.first().map(String::as_str) == Some("replay") {
        let recorded = fs::read_to_string(&command[1]).unwrap();
        let code: i32 = command[2].parse().unwrap();
        for line in recorded.lines() {
            let mut out = io::stdout().lock();
            writeln!(out, "{line}").unwrap();
            out.flush().unwrap();
        }
        fs::write(&report, recorded.lines().last().unwrap_or("")).unwrap();
        process::exit(code);
    }
    let far = match rig_line(&rig).as_deref() {
        None => fail(&report, &rig, "config_error"),
        Some([_, mode]) if mode == "down" => fail(&report, &rig, "daemon_unreachable"),
        Some([_, mode]) if mode == "local" => env::current_dir().unwrap().join("local-effects"),
        Some([_, dir]) => PathBuf::from(dir),
        Some(_) => fail(&report, &rig, "config_error"),
    };
    let word = |at: usize, default: &str| command.get(at).cloned().unwrap_or(default.into());
    let verb = word(0, "ok");
    let token = word(1, "t");
    let run_ms: u64 = word(2, "150").parse().unwrap_or(150);
    let term = Arc::new(AtomicBool::new(false));
    signal_hook::flag::register(signal_hook::consts::SIGTERM, Arc::clone(&term)).unwrap();

    let far_ms = if verb == "hang" {
        "86400000".to_string()
    } else {
        run_ms.to_string()
    };
    let mut far_end = Command::new(env::current_exe().unwrap())
        .args(["remote", &far.to_string_lossy(), &marker, &rig, &token])
        .arg(&far_ms)
        .process_group(0)
        .stdin(Stdio::piped())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .unwrap();
    let connection = far_end.stdin.take();
    if verb == "sync" {
        copy_tree(
            &env::current_dir().unwrap(),
            &far.join("synced").join(&marker),
        );
    }
    let procs = far.join("procs").join(&marker);
    let give_up = Instant::now() + Duration::from_secs(5);
    while !procs.exists() && Instant::now() < give_up {
        pause(5);
    }
    emit(json!({"type": "sync_complete", "schema_version": 1, "rig": rig, "sandbox": "fake"}));
    emit(
        json!({"type": "run_start", "schema_version": 1, "run_id": 1, "rig": rig, "sandbox": "fake"}),
    );
    if verb == "malformed" {
        println!("{{this is not json");
        println!("run_complete");
        drop(connection);
        let _ = far_end.wait();
        process::exit(0);
    }
    if verb == "lose" {
        fs::write(far.join(format!("detached-{marker}")), "").unwrap();
        drop(connection);
        fail(&report, &rig, "transport_error");
    }
    let done = far.join("done").join(&marker);
    let mut ticks = 0u32;
    let mut stopped = false;
    while !done.exists() {
        if term.load(Ordering::SeqCst) && !stopped {
            stopped = true;
            drop(connection);
            break;
        }
        ticks += 1;
        if ticks.is_multiple_of(5) {
            emit(json!({"type": "stdout", "data": format!("tick {ticks}\n")}));
        }
        pause(20);
    }
    let _ = far_end.wait();
    if !stopped {
        let operands = &command[3usize.min(command.len())..];
        let cwd = env::current_dir().unwrap();
        let at = |index: usize| cwd.join(&operands[index]);
        match verb.as_str() {
            "edit-keep" => {
                let before = fs::metadata(at(0)).unwrap().modified().unwrap();
                fs::write(at(0), &operands[1]).unwrap();
                let file = File::options().write(true).open(at(0)).unwrap();
                file.set_modified(before).unwrap();
            }
            "touch-only" => {
                let file = File::options().write(true).open(at(0)).unwrap();
                file.set_modified(std::time::SystemTime::now() + Duration::from_secs(3600))
                    .unwrap();
            }
            "plant" => {
                fs::create_dir_all(at(0).parent().unwrap()).unwrap();
                fs::write(at(0), &operands[1]).unwrap();
            }
            "plant-link" => std::os::unix::fs::symlink(&operands[1], at(0)).unwrap(),
            "leave-stage" => leave_offrig_stage(),
            "die-writeback" => {
                leave_offrig_stage();
                kill(getpid(), Signal::SIGKILL).unwrap();
            }
            _ => {}
        }
    }
    if stopped {
        let event = json!({
            "type": "run_complete", "schema_version": 1, "exit_code": null, "signal": 15,
            "rig": rig, "sandbox": "fake", "error": null
        });
        emit(event.clone());
        let _ = fs::write(&report, format!("{event}\n"));
        process::exit(143);
    }
    let code: i32 = if verb == "exit" {
        token.parse().unwrap_or(1)
    } else {
        0
    };
    let event = json!({
        "type": "run_complete", "schema_version": 1, "exit_code": code, "signal": null,
        "rig": rig, "sandbox": "fake", "error": null
    });
    emit(event.clone());
    fs::write(&report, format!("{event}\n")).unwrap();
    process::exit(code);
}

fn main() {
    let args: Vec<String> = env::args().skip(1).collect();
    match args.first().map(String::as_str) {
        Some("--version") => {
            record(json!({"kind": "version", "pid": getpid().as_raw()}));
            let shown = fs::read_to_string(here().join("version")).unwrap_or("0.11.3".into());
            println!("offrig {} (protocol v1)", shown.trim());
        }
        Some("remote") => remote(
            Path::new(&args[1]),
            &args[2],
            &args[3],
            &args[4],
            args[5].parse().unwrap(),
        ),
        Some("run") => client(&args),
        _ => {
            record(json!({"kind": "other", "argv": args}));
            process::exit(2);
        }
    }
}
