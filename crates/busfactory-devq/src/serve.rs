//! `busfactory --devq serve`: the coordinator in the foreground.

use std::path::{Path, PathBuf};
use std::sync::Arc;

use busfactory_devq_core::clock::SystemClock;
use busfactory_devq_core::config::{discover, DevqConfig};
use busfactory_devq_core::{DevqError, ErrorCode};

use crate::auth::Tokens;
use crate::coordinator::Coordinator;
use crate::server;
use crate::swarm::SwarmBackend;

/// Runs until SIGINT or SIGTERM. Jobs and their state stay in the journal.
pub fn serve(config: Option<&Path>) -> Result<(), DevqError> {
    let config = DevqConfig::load(discover(config).as_deref())?;
    let _ = tracing_subscriber::fmt()
        .with_writer(std::io::stderr)
        .try_init();
    let failed = |e: std::io::Error| DevqError::new(ErrorCode::Internal, e.to_string());
    let runtime = tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .build()
        .map_err(failed)?;
    // One coordinator per pool name for this user, whatever its state directory.
    let pool_locks = std::env::var_os("XDG_RUNTIME_DIR")
        .or_else(|| std::env::var_os("HOME"))
        .map(|dir| PathBuf::from(dir).join(".devq-locks"));
    runtime.block_on(async move {
        let listen = config.server.listen.clone();
        // `DOCKER_HOST` or the local socket. A manager that is away makes the pool unhealthy; there
        // is no local fallback.
        let backend = SwarmBackend::new(None, &config.pool.name, &config.pool.node_label)
            .with_reserve(config.server_reserve()?.unwrap_or_default())
            .with_manager_takes_jobs(config.pool.manager_takes_jobs)
            .with_node_engines(config.pool.node_engines.clone());
        let coordinator = Coordinator::open(
            config,
            pool_locks.as_deref(),
            Arc::new(backend),
            Arc::new(SystemClock),
        )?;
        let cleanup = coordinator.config().cleanup.clone();
        if !cleanup.docker_hosts.is_empty() {
            let nodes = crate::cleanup_docker::connect(&cleanup.docker_hosts, &coordinator.config().pool.name)
                .map_err(|e| DevqError::new(ErrorCode::InvalidConfig, format!("cleanup.docker_hosts: {e}")))?;
            let approved = coordinator
                .config()
                .images
                .values()
                .filter_map(|image| image.reference.split_once("@sha256:").map(|(_, digest)| digest.to_owned()))
                .collect();
            coordinator.set_janitor(crate::cleanup::Janitor {
                nodes,
                policy: crate::cleanup::Policy {
                    approved,
                    keep_last: cleanup.keep_last_images as usize,
                    pool_repos: crate::cleanup::pool_repos(coordinator.config().images.values().map(|image| image.reference.as_str())),
                },
            });
        }
        let server_config = &coordinator.config().server;
        let tokens = match &server_config.tokens_file {
            Some(path) => Tokens::load(path)?,
            None => Tokens::load_or_create(&server_config.state_dir)?,
        };
        let listener = tokio::net::TcpListener::bind(&listen).await.map_err(|e| {
            DevqError::new(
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
        println!("devq coordinator listening on {scheme}://{local}");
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
