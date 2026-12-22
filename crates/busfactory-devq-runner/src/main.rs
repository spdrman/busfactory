//! `devq-runner`, baked into worker images (#416). It runs one attempt: fetch what to do and the
//! source snapshot, run the command without a shell in a private directory, send the output and one
//! final report. Its configuration and permissions are described in `docs/devq/RUNNER.md`.
#![forbid(unsafe_code)]

#[cfg(unix)]
mod coordinator;
#[cfg(unix)]
mod run;
#[cfg(unix)]
mod spool;

#[cfg(unix)]
fn main() -> std::process::ExitCode {
    let runtime = tokio::runtime::Builder::new_multi_thread()
        .worker_threads(2)
        .enable_all()
        .build();
    let result = match runtime {
        Ok(runtime) => runtime.block_on(run::attempt()),
        Err(error) => Err(format!("cannot start: {error}")),
    };
    std::process::ExitCode::from(result.unwrap_or_else(|message| {
        eprintln!("devq-runner: {message}");
        busfactory_devq_core::outcome::exit::INFRASTRUCTURE
    }))
}

/// Jobs run in Linux containers only.
#[cfg(not(unix))]
fn main() -> std::process::ExitCode {
    eprintln!("devq-runner: only built for unix");
    std::process::ExitCode::from(busfactory_devq_core::outcome::exit::NOT_BUILT)
}
