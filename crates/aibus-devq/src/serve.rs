//! `busfactory --devq serve`: the coordinator in the foreground.

use std::path::{Path, PathBuf};
use std::sync::Arc;

use aibus_devq_core::backend::{
    Backend, BackendError, BackendErrorKind, ServiceObservation, ServiceSpec,
};
use aibus_devq_core::clock::SystemClock;
use aibus_devq_core::config::{discover, DevqConfig};
use aibus_devq_core::report::LogChunk;
use aibus_devq_core::{DevqError, ErrorCode, WorkerInfo};
use async_trait::async_trait;

use crate::auth::Tokens;
use crate::coordinator::Coordinator;
use crate::server;

/// Stands where the Swarm backend (#413) goes. It places nothing, so jobs queue and the pool
/// reports itself unhealthy; there is no local fallback.
struct NoBackend;

fn none<T>() -> Result<T, BackendError> {
    Err(BackendError::new(
        BackendErrorKind::Unavailable,
        "this build has no Swarm backend yet",
    ))
}

#[async_trait]
impl Backend for NoBackend {
    async fn health(&self) -> Result<String, BackendError> {
        none()
    }
    async fn workers(&self) -> Result<Vec<WorkerInfo>, BackendError> {
        none()
    }
    async fn create(&self, _: &ServiceSpec) -> Result<(), BackendError> {
        none()
    }
    async fn inspect(&self, _: &str) -> Result<Option<ServiceObservation>, BackendError> {
        none()
    }
    async fn list_owned(&self) -> Result<Vec<ServiceObservation>, BackendError> {
        none()
    }
    async fn logs(&self, _: &str, _: u32) -> Result<Vec<LogChunk>, BackendError> {
        none()
    }
    async fn remove(&self, _: &str) -> Result<(), BackendError> {
        none()
    }
}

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
        let coordinator = Coordinator::open(
            config,
            pool_locks.as_deref(),
            Arc::new(NoBackend),
            Arc::new(SystemClock),
        )?;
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
        let stop = async {
            #[cfg(unix)]
            {
                use tokio::signal::unix::{signal, SignalKind};
                match signal(SignalKind::terminate()) {
                    Ok(mut term) => {
                        tokio::select! {
                            _ = tokio::signal::ctrl_c() => {}
                            _ = term.recv() => {}
                        }
                    }
                    Err(_) => {
                        let _ = tokio::signal::ctrl_c().await;
                    }
                }
            }
            #[cfg(not(unix))]
            let _ = tokio::signal::ctrl_c().await;
        };
        tokio::select! {
            served = server::serve(coordinator.clone(), tokens, listener, stop) => served,
            () = coordinator.run() => Ok(()),
        }
    })
}
