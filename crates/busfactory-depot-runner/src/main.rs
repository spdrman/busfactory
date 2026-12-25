#![forbid(unsafe_code)]

#[cfg(unix)]
mod coordinator;
#[cfg(unix)]
mod keep;
#[cfg(unix)]
mod run;
#[cfg(unix)]
mod spool;

#[cfg(unix)]
async fn hand_in(args: &[String]) -> Result<u8, String> {
    let dir = std::path::PathBuf::from(args.first().ok_or("hand-in needs the spool directory")?);
    let once = args.iter().any(|a| a == "--once");
    let keep = std::env::var("DEPOT_SPOOL_KEEP_SECONDS")
        .ok()
        .and_then(|v| v.parse::<u64>().ok())
        .unwrap_or(86_400);
    loop {
        for path in spool::expire(
            &dir,
            std::time::SystemTime::now(),
            std::time::Duration::from_secs(keep),
        ) {
            eprintln!(
                "depot-runner: dropped {}, older than {keep} s",
                path.display()
            );
        }
        for path in spool::pending(&dir) {
            let spooled = match spool::read(&path) {
                Ok(spooled) => spooled,
                Err(e) => {
                    eprintln!("depot-runner: {e}");
                    continue;
                }
            };
            let delivered = match coordinator::Coordinator::resume(
                &spooled.base,
                &spooled.token,
                spooled.ca_pem.as_deref(),
            ) {
                Ok(coordinator) => coordinator.resend(&spooled.report).await,
                Err(e) => Err(e),
            };
            match delivered {
                Ok(()) => {
                    let _ = std::fs::remove_file(&path);
                    if let Some(passenger) = path.parent().filter(|passenger| *passenger != dir) {
                        let _ = std::fs::remove_dir(passenger);
                    }
                }
                Err(e) => eprintln!("depot-runner: {} not delivered yet: {e}", path.display()),
            }
        }
        if once {
            return Ok(0);
        }
        tokio::time::sleep(std::time::Duration::from_secs(15)).await;
    }
}

#[cfg(unix)]
fn main() -> std::process::ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let runtime = tokio::runtime::Builder::new_multi_thread()
        .worker_threads(2)
        .enable_all()
        .build();
    let result = match runtime {
        Ok(runtime) => runtime.block_on(async {
            match args.first().map(String::as_str) {
                Some("hand-in") => hand_in(&args[1..]).await,
                _ => run::trip().await,
            }
        }),
        Err(error) => Err(format!("cannot start: {error}")),
    };
    std::process::ExitCode::from(result.unwrap_or_else(|message| {
        eprintln!("depot-runner: {message}");
        busfactory_depot_core::outcome::exit::INFRASTRUCTURE
    }))
}

#[cfg(not(unix))]
fn main() -> std::process::ExitCode {
    eprintln!("depot-runner: only built for unix");
    std::process::ExitCode::from(busfactory_depot_core::outcome::exit::NOT_BUILT)
}
