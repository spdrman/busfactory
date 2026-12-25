use std::path::{Path, PathBuf};
use std::sync::Arc;

use busfactory_depot_core::clock::SystemClock;
use busfactory_depot_core::config::{discover, DepotConfig};
use busfactory_depot_core::{DepotError, ErrorCode};

use crate::auth::Tokens;
use crate::coordinator::Coordinator;
use crate::server;
use crate::swarm::SwarmBackend;

pub fn serve(config_flag: Option<&Path>) -> Result<(), DepotError> {
    let config = DepotConfig::load(discover(config_flag).as_deref())?;
    let _ = tracing_subscriber::fmt()
        .with_writer(std::io::stderr)
        .try_init();
    let failed = |e: std::io::Error| DepotError::new(ErrorCode::Internal, e.to_string());
    let runtime = tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .build()
        .map_err(failed)?;
    let fleet_locks = std::env::var_os("XDG_RUNTIME_DIR")
        .or_else(|| std::env::var_os("HOME"))
        .map(|dir| PathBuf::from(dir).join(".depot-locks"));
    runtime.block_on(async move {
        let listen = config.server.listen.clone();
        let backend = SwarmBackend::new(None, &config.fleet.name, &config.fleet.node_label)
            .with_reserve(config.server_reserve()?.unwrap_or_default())
            .with_manager_takes_passengers(config.fleet.manager_takes_passengers)
            .with_bus_roles(config.bus_roles())
            .with_bus_engines(config.fleet.bus_engines.clone())
            .with_call_timeout(std::time::Duration::from_millis(
                config.limits.docker_call_timeout_ms,
            ))
            .with_stale_limit(std::time::Duration::from_secs(
                config.limits.manager_stale_seconds,
            ));
        let coordinator = Coordinator::open(
            config,
            fleet_locks.as_deref(),
            Arc::new(backend),
            Arc::new(SystemClock),
        )?;
        coordinator.refuse_another_coordinator().await?;
        if let Some(janitor) = crate::cleanup_docker::janitor(&coordinator.config())? {
            coordinator.set_janitor(janitor);
        }
        coordinator.set_config_path(discover(config_flag));
        let reloading = coordinator.clone();
        tokio::spawn(async move {
            #[cfg(unix)]
            if let Ok(mut hup) = tokio::signal::unix::signal(tokio::signal::unix::SignalKind::hangup()) {
                while hup.recv().await.is_some() {
                    match reloading.reload("coordinator") {
                        Ok(done) => tracing::info!(changed = %done.changed.join(", "), restart_needed = %done.restart_needed.join(", "), "reloaded the config"),
                        Err(e) => tracing::warn!(error = %e, "could not reload the config, still running on the old one"),
                    }
                }
            }
        });
        let server_config = &coordinator.config().server;
        let tokens = match &server_config.tokens_file {
            Some(path) => Tokens::load(path)?,
            None => Tokens::load_or_create(&server_config.state_dir)?,
        };
        let listener = tokio::net::TcpListener::bind(&listen).await.map_err(|e| {
            DepotError::new(
                ErrorCode::InvalidConfig,
                format!("cannot listen on {listen}: {e}"),
            )
        })?;
        let local = listener.local_addr().map_err(failed)?;
        let scheme = if server_config.tls_cert.is_some() {
            "https"
        } else {
            "http"
        };
        println!("depot coordinator listening on {scheme}://{local}");
        let signal_name = Arc::new(std::sync::Mutex::new("none"));
        let stop = {
            let signal_name = signal_name.clone();
            async move {
                #[cfg(unix)]
                {
                    use tokio::signal::unix::{signal, SignalKind};
                    match signal(SignalKind::terminate()) {
                        Ok(mut term) => {
                            tokio::select! {
                                _ = tokio::signal::ctrl_c() => *signal_name.lock().unwrap_or_else(|e| e.into_inner()) = "SIGINT",
                                _ = term.recv() => *signal_name.lock().unwrap_or_else(|e| e.into_inner()) = "SIGTERM",
                            }
                        }
                        Err(_) => {
                            let _ = tokio::signal::ctrl_c().await;
                            *signal_name.lock().unwrap_or_else(|e| e.into_inner()) = "SIGINT";
                        }
                    }
                }
                #[cfg(not(unix))]
                {
                    let _ = tokio::signal::ctrl_c().await;
                    *signal_name.lock().unwrap_or_else(|e| e.into_inner()) = "SIGINT";
                }
            }
        };
        let ended = tokio::select! {
            served = server::serve(coordinator.clone(), tokens, listener, stop) => served,
            () = coordinator.run() => Ok(()),
        };
        let signal = *signal_name.lock().unwrap_or_else(|e| e.into_inner());
        coordinator.record_stop(signal);
        ended
    })
}
