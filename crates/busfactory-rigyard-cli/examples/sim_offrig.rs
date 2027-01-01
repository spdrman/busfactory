use std::collections::BTreeMap;
use std::env;
use std::fs::{self, OpenOptions};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::{self, Command, Stdio};
use std::time::UNIX_EPOCH;

use serde_json::{json, Value};
use sha2::{Digest, Sha256};

type Recorded = BTreeMap<String, (u64, u64, String)>;

fn here() -> PathBuf {
    env::current_exe().unwrap().parent().unwrap().to_path_buf()
}

fn emit(event: &Value) {
    let mut out = std::io::stdout().lock();
    if writeln!(out, "{event}").and_then(|()| out.flush()).is_err() {
        process::exit(141);
    }
}

fn digest(bytes: &[u8]) -> String {
    Sha256::digest(bytes)
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect()
}

fn files_under(root: &Path) -> Vec<String> {
    let mut found = Vec::new();
    let mut pending = vec![root.to_path_buf()];
    while let Some(dir) = pending.pop() {
        for item in fs::read_dir(&dir).unwrap().flatten() {
            let kind = fs::symlink_metadata(item.path()).unwrap().file_type();
            if kind.is_dir() {
                pending.push(item.path());
            } else if kind.is_file() {
                found.push(
                    item.path()
                        .strip_prefix(root)
                        .unwrap()
                        .to_string_lossy()
                        .into_owned(),
                );
            }
        }
    }
    found.sort();
    found
}

fn stat(path: &Path) -> (u64, u64) {
    const TICK_SECONDS: u64 = 3600;
    let meta = fs::metadata(path).unwrap();
    let seconds = meta
        .modified()
        .unwrap()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_secs());
    (meta.len(), seconds / TICK_SECONDS)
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

fn finish(report: &str, event: &Value, code: i32) -> ! {
    emit(event);
    let _ = fs::write(report, format!("{event}\n"));
    process::exit(code)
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
    finish(report, &event, 125)
}

fn sync_down(project: &Path, sandbox: &Path) -> Recorded {
    let _ = fs::remove_dir_all(sandbox);
    fs::create_dir_all(sandbox).unwrap();
    let mut recorded = Recorded::new();
    for path in files_under(project) {
        let target = sandbox.join(&path);
        fs::create_dir_all(target.parent().unwrap()).unwrap();
        fs::copy(project.join(&path), &target).unwrap();
        let (size, tick) = stat(&target);
        let sha = digest(&fs::read(&target).unwrap());
        recorded.insert(path, (size, tick, sha));
    }
    recorded
}

fn write_back(project: &Path, sandbox: &Path, recorded: &Recorded, lossy: bool) {
    for path in files_under(sandbox) {
        let from = sandbox.join(&path);
        let delivered = match recorded.get(&path) {
            None => true,
            Some(_) if lossy => false,
            Some((size, tick, sha)) => {
                let (now_size, now_tick) = stat(&from);
                (now_size, now_tick) != (*size, *tick) && digest(&fs::read(&from).unwrap()) != *sha
            }
        };
        if delivered {
            let to = project.join(&path);
            fs::create_dir_all(to.parent().unwrap()).unwrap();
            fs::copy(&from, &to).unwrap();
        }
    }
    for path in recorded.keys() {
        if !sandbox.join(path).exists() {
            let _ = fs::remove_file(project.join(path));
        }
    }
}

fn client(args: &[String]) {
    let mut report = None;
    let mut rig = None;
    let mut marker = None;
    let mut vars = Vec::new();
    let mut command: Vec<String> = Vec::new();
    let mut it = args.iter().skip(1);
    while let Some(arg) = it.next() {
        match arg.as_str() {
            "--rig" => rig = it.next().cloned(),
            "--report-file" => report = it.next().cloned(),
            "-e" => {
                if let Some((name, value)) = it.next().and_then(|pair| pair.split_once('=')) {
                    if name == "RIGYARD_ATTEMPT_ID" {
                        marker = Some(value.to_string());
                    }
                    vars.push((name.to_string(), value.to_string()));
                }
            }
            "--" => {
                command = it.cloned().collect();
                break;
            }
            _ => {}
        }
    }
    let project = env::current_dir().unwrap();
    let mut line = OpenOptions::new()
        .create(true)
        .append(true)
        .open(here().join("invocations.ndjson"))
        .unwrap();
    writeln!(
        line,
        "{}",
        json!({"kind": "run", "argv": args, "cwd": project, "rig": rig, "marker": marker})
    )
    .unwrap();
    let (Some(report), Some(rig), Some(marker)) = (report, rig, marker) else {
        process::exit(125);
    };
    let words = rig_line(&rig);
    let (far, lossy) = match words.as_deref() {
        None => fail(&report, &rig, "config_error"),
        Some([_, mode]) if mode == "down" => fail(&report, &rig, "daemon_unreachable"),
        Some([_, far]) => (PathBuf::from(far), false),
        Some([_, far, mode]) if mode == "lossy" => (PathBuf::from(far), true),
        Some(_) => fail(&report, &rig, "config_error"),
    };
    let sandbox = far.join("sandbox").join(&marker);
    let recorded = sync_down(&project, &sandbox);
    emit(&json!({"type": "sync_complete", "schema_version": 1, "rig": rig, "sandbox": "sim"}));
    emit(
        &json!({"type": "run_start", "schema_version": 1, "run_id": 1, "rig": rig, "sandbox": "sim"}),
    );
    let Some((program, operands)) = command.split_first() else {
        process::exit(125);
    };
    let ran = Command::new(program)
        .args(operands)
        .current_dir(&sandbox)
        .env_clear()
        .envs(env::var("PATH").map(|path| ("PATH".to_string(), path)))
        .envs(vars)
        .stdin(Stdio::null())
        .output();
    let code = match ran {
        Ok(output) => {
            for (kind, bytes) in [("stdout", &output.stdout), ("stderr", &output.stderr)] {
                if !bytes.is_empty() {
                    emit(&json!({"type": kind, "data": String::from_utf8_lossy(bytes)}));
                }
            }
            output.status.code().unwrap_or(137)
        }
        Err(_) => 127,
    };
    write_back(&project, &sandbox, &recorded, lossy);
    let event = json!({
        "type": "run_complete", "schema_version": 1, "exit_code": code, "signal": null,
        "rig": rig, "sandbox": "sim", "error": null
    });
    finish(&report, &event, code)
}

fn main() {
    let args: Vec<String> = env::args().skip(1).collect();
    match args.first().map(String::as_str) {
        Some("--version") => println!("offrig 0.11.3 (protocol v1)"),
        Some("run") => client(&args),
        _ => process::exit(2),
    }
}
