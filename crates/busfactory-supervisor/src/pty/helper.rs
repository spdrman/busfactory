use std::ffi::OsString;
use std::io::IsTerminal;

use rustix::process::{getppid, ioctl_tiocsctty, setsid, Pid};

pub const MARKER: &str = "--busfactory-internal-pty";

pub(crate) fn parse(args: Vec<OsString>) -> Option<(Pid, OsString, std::vec::IntoIter<OsString>)> {
    let mut args = args.into_iter();
    let supervisor = args
        .next()
        .and_then(|p| p.to_str().and_then(|p| p.parse::<i32>().ok()))
        .and_then(Pid::from_raw)?;
    let program = args
        .next()
        .filter(|p| std::path::Path::new(p).is_absolute())?;
    Some((supervisor, program, args))
}

pub fn run(args: Vec<OsString>) -> u8 {
    let Some((supervisor, program, args)) = parse(args) else {
        eprintln!("busfactory: internal mode, not a command");
        return 2;
    };
    if !std::io::stdin().is_terminal() {
        eprintln!("busfactory: internal mode, not a command");
        return 2;
    }
    if getppid() != Some(supervisor) {
        eprintln!("busfactory: the supervisor is gone");
        return 1;
    }
    if let Err(e) = setsid().and_then(|_| ioctl_tiocsctty(std::io::stdin())) {
        eprintln!("busfactory: cannot take the terminal: {e}");
        return 70;
    }
    #[cfg(target_os = "linux")]
    {
        crate::reaper::serve(supervisor, program, args)
    }
    #[cfg(not(target_os = "linux"))]
    {
        let failed = std::os::unix::process::CommandExt::exec(
            std::process::Command::new(&program).args(args),
        );
        eprintln!(
            "busfactory: cannot start {}: {failed}",
            program.to_string_lossy()
        );
        if failed.kind() == std::io::ErrorKind::NotFound {
            127
        } else {
            126
        }
    }
}
