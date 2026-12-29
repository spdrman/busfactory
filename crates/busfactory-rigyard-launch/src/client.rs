use std::os::unix::process::CommandExt;
use std::path::Path;
use std::process::{Command, Stdio};

use nix::sys::signal::{kill, Signal};
use nix::unistd::Pid;
use signal_hook::consts::{SIGHUP, SIGINT, SIGTERM};
use signal_hook::iterator::Signals;

use crate::spec::LaunchSpec;

pub fn run(spec: &LaunchSpec, report: &Path) -> i32 {
    let Ok(exe) = std::env::current_exe() else {
        eprintln!("rigyard-launch: cannot find itself");
        return 70;
    };
    let Ok(text) = serde_json::to_string(spec) else {
        return 70;
    };
    let mut child = match Command::new(exe)
        .arg("supervise")
        .arg("--report")
        .arg(report)
        .arg("--spec")
        .arg(text)
        .stdin(Stdio::piped())
        .process_group(0)
        .spawn()
    {
        Ok(child) => child,
        Err(e) => {
            eprintln!("rigyard-launch: cannot start the supervisor: {e}");
            return 70;
        }
    };
    let pid = Pid::from_raw(child.id() as i32);
    let control = child.stdin.take();
    let mut signals = match Signals::new([SIGTERM, SIGINT, SIGHUP]) {
        Ok(s) => s,
        Err(e) => {
            eprintln!("rigyard-launch: cannot watch signals: {e}");
            return 70;
        }
    };
    let handle = signals.handle();
    let forwarder = std::thread::spawn(move || {
        for sig in signals.forever() {
            if let Ok(signal) = Signal::try_from(sig) {
                let _ = kill(pid, signal);
            }
        }
    });
    let status = child.wait();
    handle.close();
    let _ = forwarder.join();
    drop(control);
    match status.map(|s| s.code()) {
        Ok(Some(code)) => code,
        _ => {
            eprintln!(
                "rigyard-launch: the supervisor died without a report, so processes of {} may be left over",
                spec.name()
            );
            70
        }
    }
}
