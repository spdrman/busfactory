//! `busfactory mcp`: the stdio MCP server of `busfactory-mcp`. stdout carries JSON-RPC and nothing else;
//! the log goes to stderr, through the redactor, at the level `-v`, `BUSFACTORY_LOG` or `RUST_LOG`
//! give (warnings by default).

use std::io::IsTerminal;
use std::path::Path;
use std::sync::Arc;

use busfactory_core::config;
use busfactory_core::persist::paths::project_dir;
use busfactory_core::{AccountName, BusfactoryError, Redactor};
use busfactory_depot::client::HttpClient;
use busfactory_depot::commands::stage_workspace;
use busfactory_depot::reload::ReloadingClient;
use busfactory_depot_core::client::DepotClient;
use busfactory_depot_core::config::{self as depot_config, DepotConfig};
use busfactory_depot_core::DepotError;
use busfactory_mcp::{Caps, ConfirmConfig, Depot, Server, ShiftConfig};
use busfactory_provider::Secret;
use tracing_subscriber::layer::SubscriberExt;
use tracing_subscriber::Layer;

use crate::cli::{ConfirmMode, Global, McpArgs};
use crate::logging;
use crate::mcp_http;

pub fn mcp(g: &Global, args: &McpArgs, redactor: &Redactor) -> Result<u8, BusfactoryError> {
    if let Some(link) = &args.journey_link {
        return crate::journey_cmd::serve(g, link, redactor);
    }
    if args.depot && args.http.is_some() {
        return Err(BusfactoryError::Usage(
            "--depot is served on stdio only: its paths are the caller's own machine".into(),
        ));
    }
    let has = |cap: &str| args.allow.iter().any(|a| a == cap);
    let mut caps = Caps::new(
        has("write"),
        has("gates"),
        has("run"),
        args.allow_tool.clone(),
    )
    .map_err(BusfactoryError::Usage)?;
    for cap in &args.allow {
        caps.allow(cap).map_err(BusfactoryError::Usage)?;
    }
    caps.no_provenance = args.no_provenance;
    if args.max_route_stops.is_some() && !caps.write {
        return Err(BusfactoryError::Usage(
            "--max-route-stops needs --allow write".into(),
        ));
    }
    if args.max_route_stops == Some(0) {
        return Err(BusfactoryError::Usage(
            "--max-route-stops is at least 1".into(),
        ));
    }
    caps.max_route_stops = args.max_route_stops;
    let want_setup = caps.depot_setup;
    if args.session.is_some() && !caps.session() {
        return Err(BusfactoryError::Usage(
            "--session needs a session tool: --allow session-status, session-send, ... (docs/MCP.md)".into(),
        ));
    }
    if caps.depot_control && !args.depot {
        return Err(BusfactoryError::Usage(
            "--allow depot-control needs --depot: it adds to the depot tools".into(),
        ));
    }
    if caps.depot_setup && !args.depot {
        return Err(BusfactoryError::Usage(
            "--allow depot-setup needs --depot: it adds to the depot tools".into(),
        ));
    }
    let capped = args.max_executions.is_some()
        || args.max_concurrent_executions.is_some()
        || args.max_cost_usd.is_some();
    if capped && !caps.run {
        return Err(BusfactoryError::Usage(
            "--max-executions, --max-concurrent-executions and --max-cost-usd need --allow run"
                .into(),
        ));
    }
    if args.max_executions == Some(0) || args.max_concurrent_executions == Some(0) {
        return Err(BusfactoryError::Usage(
            "--max-executions and --max-concurrent-executions are at least 1".into(),
        ));
    }
    if args
        .max_cost_usd
        .is_some_and(|c| !c.is_finite() || c <= 0.0)
    {
        return Err(BusfactoryError::Usage(
            "--max-cost-usd is a positive number".into(),
        ));
    }

    // A depot config that does not parse stops the start like any other usage error. One that
    // cannot make a client (no `client.token_file`, a token file that cannot be read) does too on a
    // terminal, where the person sees the message. Otherwise stderr goes unread, so the server starts
    // without the depot tools and says why in `initialize` and in the refusal of a `depot_*` call
    // (#493). Nothing connects until the first call.
    let mut depot_off = None;
    let depot = if args.depot {
        let path = depot_config::discover(g.config.as_deref());
        let config =
            DepotConfig::load(path.as_deref()).map_err(|e| BusfactoryError::Usage(e.message))?;
        let config = match args.coordinator.as_deref() {
            Some(name) => config
                .select(name)
                .map_err(|e| BusfactoryError::Usage(e.message))?,
            None => config,
        };
        match depot_fleet(config, g.config.as_deref(), args.coordinator.as_deref()) {
            Ok(fleet) => Some(fleet),
            Err(e) if !std::io::stdout().is_terminal() => {
                depot_off = Some(format!(
                    "the depot tools are off: {} (depot config: {})",
                    e.message,
                    path.as_deref()
                        .map_or("none found".into(), |p| p.display().to_string())
                ));
                None
            }
            Err(e) => return Err(BusfactoryError::Usage(e.message)),
        }
    } else {
        None
    };

    // The address and the token are settled before anything is created: a refused address leaves
    // no audit file and no socket behind.
    let http = args
        .http
        .as_deref()
        .map(|text| http_setup(text, redactor))
        .transpose()?;

    let directives = std::env::var("BUSFACTORY_LOG")
        .or_else(|_| std::env::var("RUST_LOG"))
        .ok();
    let (targets, bad) = logging::filter(g, directives.as_deref());
    let _ = tracing::subscriber::set_global_default(tracing_subscriber::registry().with(
        busfactory_core::redact::layer(redactor.clone(), std::io::stderr).with_filter(targets),
    ));
    for d in bad {
        tracing::warn!("log directive {d:?} ignored");
    }

    tracing::info!(
        write = caps.write,
        gates = caps.gates,
        run = caps.run,
        session = caps.session(),
        "busfactory mcp starting"
    );
    #[cfg(not(unix))]
    let caps_session = caps.session();
    // With `--depot`, `--config` names the depot config, so it does not stand in for busfactory's own.
    let project = g.project_dir()?;
    let paths = if args.depot {
        busfactory_core::persist::paths::Paths::from_env()
            .map_err(|e| std::io::Error::other(e.to_string()))?
    } else {
        g.paths()?
    };
    // `--max-cost-usd` defaults to the configured per-run limit. Reading the config reads no
    // credential; the first run's own process does that, when it starts.
    let runs = if caps.run {
        let loaded = config::load(
            &paths.config_file(),
            Some(&project_dir(&project).join("settings.toml")),
        )?;
        let mut runs = ShiftConfig::new(
            std::env::current_exe()?,
            args.max_cost_usd
                .unwrap_or(loaded.config.limits.max_cost_usd),
        );
        runs.run_max_cost_usd = loaded.config.limits.max_cost_usd;
        runs.max_executions = args.max_executions.unwrap_or(runs.max_executions);
        runs.max_concurrent_executions = args
            .max_concurrent_executions
            .unwrap_or(runs.max_concurrent_executions);
        Some(runs)
    } else {
        None
    };
    let confirm = ConfirmConfig {
        elicit: args.confirm == ConfirmMode::Elicit,
        run_cap_usd: runs
            .as_ref()
            .map(|r| r.max_cost_usd.min(r.run_max_cost_usd)),
        ..ConfirmConfig::default()
    };
    let mut server = Server::new(
        caps,
        project,
        &paths,
        std::env::var_os("HOME").map(Into::into),
        redactor.clone(),
    )?
    .with_confirm(confirm);
    if let Some(runs) = runs {
        server = server.with_runs(runs);
    }
    // The live-session tools reach a terminal session through its control socket (#274), and so
    // does the capability state (#476): the session holds the lock and the keyboard's grants, and
    // this process asks it. Nothing connects until the first call.
    #[cfg(not(unix))]
    if caps_session {
        return Err(BusfactoryError::Usage(
            "the live-session tools talk over a Unix socket, which this platform does not have"
                .into(),
        ));
    }
    #[cfg(unix)]
    {
        let dir = busfactory_control::default_runtime_dir();
        server = server.with_session(Arc::new(busfactory_control::Link::new(
            dir,
            args.session.clone(),
        )));
        let named = args
            .client_name
            .clone()
            .or_else(|| std::env::var("BUSFACTORY_CLIENT_NAME").ok());
        if let Some(name) = named.filter(|n| !n.trim().is_empty()) {
            server = server.with_client_name(name);
        }
    }
    if let Some(depot) = depot {
        let shell: Arc<dyn busfactory_depot_core::probe::HostShell> =
            Arc::new(busfactory_mcp::SshShell::default());
        if want_setup {
            let path = depot_config::discover(g.config.as_deref()).ok_or_else(|| {
                BusfactoryError::Usage("--allow depot-setup needs a depot config file to write the client settings into".into())
            })?;
            let connect: busfactory_depot::setup_config::Connect = Arc::new(|config| {
                Ok(Arc::new(HttpClient::connect(config)?) as Arc<dyn DepotClient>)
            });
            let setup = busfactory_depot::setup_config::ConfiguredSetup::from_files(
                &path,
                depot.config.clone(),
                shell.clone(),
                connect,
            )
            .map_err(BusfactoryError::Usage)?;
            server = server.with_setup(Arc::new(setup));
        }
        server = server
            .with_fleet(Arc::new(busfactory_depot::fleet_admin::FleetAdmin::new(
                depot.config.clone(),
                depot_config::discover(g.config.as_deref()),
            )))
            .with_depot(depot)
            .with_host_shell(shell)
            .with_depot_admin(Arc::new(busfactory_depot::mcp_admin::Admin {
                config: g.config.clone(),
                coordinator: args.coordinator.clone(),
            }));
    }
    if let Some(why) = depot_off {
        server = server.with_depot_off(why);
    }
    server = server.with_commands(std::env::current_exe()?);
    match http {
        Some((bind, token)) => mcp_http::serve(server, bind, args.origin.clone(), token),
        None => busfactory_mcp::serve_stdio(server),
    }
    .map_err(|e| BusfactoryError::Io(std::io::Error::other(e)))?;
    Ok(0)
}

/// The fleet behind `--depot`: the coordinator over HTTP, and the same luggage packer
/// `busfactory depot submit` uses. The MCP tools check the workspace roots before they call it.
pub(crate) fn depot_fleet(
    config: DepotConfig,
    flag: Option<&Path>,
    coordinator: Option<&str>,
) -> Result<Depot, DepotError> {
    HttpClient::connect(&config)?;
    let client: Arc<dyn DepotClient> = Arc::new(ReloadingClient::new(flag, coordinator));
    let (pool, settings) = (client.clone(), config.clone());
    Ok(Depot {
        client,
        config,
        stage: Box::new(move |root| {
            let (pool, settings) = (pool.clone(), settings.clone());
            Box::pin(async move { stage_workspace(pool.as_ref(), &settings, root).await })
        }),
    })
}

/// `--http <addr>`: the loopback address (anything else is a usage error, and there is no flag
/// to allow it) and the bearer token. The token is `BUSFACTORY_MCP_TOKEN`, or 32 random bytes printed
/// once to stderr with the header line to paste; it is never written anywhere else, and it is
/// registered with the redactor so a log line that quoted it would be scrubbed.
fn http_setup(
    text: &str,
    redactor: &Redactor,
) -> Result<(std::net::SocketAddr, Secret<String>), BusfactoryError> {
    let bind: std::net::SocketAddr = text.parse().map_err(|_| {
        BusfactoryError::Usage(format!(
            "--http wants <ip>:<port> such as 127.0.0.1:7777, not {text:?}"
        ))
    })?;
    if !bind.ip().is_loopback() {
        return Err(BusfactoryError::Usage(format!(
            "--http binds the loopback interface only (127.0.0.0/8 or ::1), and {} is not on it; \
             there is no flag to change that. For a client on another machine use an SSH tunnel, \
             see docs/MCP.md",
            bind.ip()
        )));
    }
    let token = match std::env::var("BUSFACTORY_MCP_TOKEN") {
        Ok(t) if t.len() >= 16 && t.bytes().all(|b| b.is_ascii_graphic()) => t,
        Ok(_) => {
            return Err(BusfactoryError::Usage(
                "BUSFACTORY_MCP_TOKEN must be at least 16 visible ASCII characters".into(),
            ))
        }
        Err(_) => {
            let t: String = rand::random::<[u8; 32]>()
                .iter()
                .map(|b| format!("{b:02x}"))
                .collect();
            eprintln!(
                "busfactory mcp: BUSFACTORY_MCP_TOKEN is not set, so this run made a token. It is shown once and not stored.\n\
                 Authorization: Bearer {t}"
            );
            t
        }
    };
    redactor.register(&AccountName("mcp-http-token".into()), &token);
    Ok((bind, Secret::new(token)))
}
