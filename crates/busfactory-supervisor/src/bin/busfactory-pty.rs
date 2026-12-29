#![forbid(unsafe_code)]

fn main() -> std::process::ExitCode {
    #[cfg(unix)]
    {
        let mut args = std::env::args_os().skip(1);
        match args.next() {
            Some(a) if a == busfactory_supervisor::pty::HELPER_MARKER => {
                return std::process::ExitCode::from(busfactory_supervisor::pty::run_helper(
                    args.collect(),
                ));
            }
            Some(a) if a == busfactory_supervisor::pty::HOOK_MARKER => {
                return std::process::ExitCode::from(busfactory_supervisor::pty::run_hook(
                    args.collect(),
                ));
            }
            _ => {}
        }
    }
    eprintln!("busfactory-pty: only as the pty host starts it");
    std::process::ExitCode::from(2)
}
