//! `busfactory mcp`: the stdio MCP server of `busfactory-mcp`. stdout carries JSON-RPC and nothing else;
//! the log goes to stderr, through the redactor, at the level `-v`, `BUSFACTORY_LOG` or `RUST_LOG`
//! give (warnings by default).

use std::io::IsTerminal;
use std::path::Path;
use std::sync::Arc;

use busfactory_core::config;
use busfactory_core::persist::paths::project_dir;
use busfactory_core::{AccountName, BusfactoryError, Redactor};
use busfactory_devq::client::HttpClient;
use busfactory_devq::commands::stage_workspace;
use busfactory_devq::reload::ReloadingClient;
use busfactory_devq_core::client::DevqClient;
use busfactory_devq_core::config::{self as devq_config, DevqConfig};
use busfactory_devq_core::DevqError;
use busfactory_mcp::{Caps, ConfirmConfig, Devq, RunConfig, Server};
use busfactory_provider::Secret;
use tracing_subscriber::layer::SubscriberExt;
use tracing_subscriber::Layer;

use crate::cli::{ConfirmMode, Global, McpArgs};
use crate::logging;
use crate::mcp_http;

pub fn mcp(g: &Global, args: &McpArgs, redactor: &Redactor) -> Result<u8, BusfactoryError> {
    if args.devq && args.http.is_some() {
        return Err(BusfactoryError::Usage(
            "--devq is served on stdio only: its paths are the caller's own machine".into(),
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
    if args.max_workflow_steps.is_some() && !caps.write {
        return Err(BusfactoryError::Usage(
            "--max-workflow-steps needs --allow write".into(),
        ));
    }
    if args.max_workflow_steps == Some(0) {
        return Err(BusfactoryError::Usage(
            "--max-workflow-steps is at least 1".into(),
        ));
    }
    caps.max_workflow_steps = args.max_workflow_steps;
    let want_setup = caps.devq_setup;
    if args.session.is_some() && !caps.session() {
        return Err(BusfactoryError::Usage(
            "--session needs a session tool: --allow session-status, session-send, ... (docs/MCP.md)".into(),
        ));
    }
    if caps.devq_control && !args.devq {
        return Err(BusfactoryError::Usage(
            "--allow devq-control needs --devq: it adds to the devq tools".into(),
        ));
    }
    if caps.devq_setup && !args.devq {
        return Err(BusfactoryError::Usage(
            "--allow devq-setup needs --devq: it adds to the devq tools".into(),
        ));
    }
    let capped = args.max_runs.is_some()
        || args.max_concurrent_runs.is_some()
        || args.max_cost_usd.is_some();
    if capped && !caps.run {
        return Err(BusfactoryError::Usage(
            "--max-runs, --max-concurrent-runs and --max-cost-usd need --allow run".into(),
        ));
    }
    if args.max_runs == Some(0) || args.max_concurrent_runs == Some(0) {
        return Err(BusfactoryError::Usage(
            "--max-runs and --max-concurrent-runs are at least 1".into(),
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

    // A devq config that does not parse stops the start like any other usage error. One that
    // cannot make a client (no `client.token_file`, a token file that cannot be read) does too on a
    // terminal, where the person sees the message. Otherwise stderr goes unread, so the server starts
    // without the devq tools and says why in `initialize` and in the refusal of a `devq_*` call
    // (#493). Nothing connects until the first call.
    let mut devq_off = None;
    let devq = if args.devq {
        let path = devq_config::discover(g.config.as_deref());
        let config =
            DevqConfig::load(path.as_deref()).map_err(|e| BusfactoryError::Usage(e.message))?;
        let config = match args.coordinator.as_deref() {
            Some(name) => config
                .select(name)
                .map_err(|e| BusfactoryError::Usage(e.message))?,
            None => config,
        };
        match devq_pool(config, g.config.as_deref(), args.coordinator.as_deref()) {
            Ok(pool) => Some(pool),
            Err(e) if !std::io::stdout().is_terminal() => {
                devq_off = Some(format!(
                    "the devq tools are off: {} (devq config: {})",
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
    // With `--devq`, `--config` names the devq config, so it does not stand in for busfactory's own.
    let project = g.project_dir()?;
    let paths = if args.devq {
        busfactory_core::persist::paths::Paths::from_env()
            .map_err(|e| std::io::Error::other(e.to_string()))?
    } else {
        g.paths()?
    };
    // `--max-cost-usd` defaults to the configured per-run limit. Reading the config reads no
    // credential; the first run's own process does that, when it starts.
    let commands = !caps.commands.is_empty();
    let runs = if caps.run {
        let loaded = config::load(
            &paths.config_file(),
            Some(&project_dir(&project).join("settings.toml")),
        )?;
        let mut runs = RunConfig::new(
            std::env::current_exe()?,
            args.max_cost_usd
                .unwrap_or(loaded.config.limits.max_cost_usd),
        );
        runs.max_runs = args.max_runs.unwrap_or(runs.max_runs);
        runs.max_concurrent = args.max_concurrent_runs.unwrap_or(runs.max_concurrent);
        Some(runs)
    } else {
        None
    };
    let confirm = ConfirmConfig {
        elicit: args.confirm == ConfirmMode::Elicit,
        run_cap_usd: runs.as_ref().map(|r| r.max_cost_usd),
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
    if let Some(devq) = devq {
        let shell: Arc<dyn busfactory_devq_core::probe::HostShell> =
            Arc::new(busfactory_mcp::SshShell::default());
        if want_setup {
            let path = devq_config::discover(g.config.as_deref()).ok_or_else(|| {
                BusfactoryError::Usage(
                    "--allow devq-setup needs a devq config file to write the client settings into"
                        .into(),
                )
            })?;
            let connect: busfactory_devq::setup_config::Connect =
                Arc::new(
                    |config| Ok(Arc::new(HttpClient::connect(config)?) as Arc<dyn DevqClient>),
                );
            let setup = busfactory_devq::setup_config::ConfiguredSetup::from_files(
                &path,
                devq.config.clone(),
                shell.clone(),
                connect,
            )
            .map_err(BusfactoryError::Usage)?;
            server = server.with_setup(Arc::new(setup));
        }
        server = server.with_devq(devq).with_host_shell(shell);
    }
    if let Some(why) = devq_off {
        server = server.with_devq_off(why);
    }
    if commands {
        server = server.with_commands(std::env::current_exe()?);
    }
    match http {
        Some((bind, token)) => mcp_http::serve(server, bind, args.origin.clone(), token),
        None => busfactory_mcp::serve_stdio(server),
    }
    .map_err(|e| BusfactoryError::Io(std::io::Error::other(e)))?;
    Ok(0)
}

/// The pool behind `--devq`: the coordinator over HTTP, and the same snapshot packer
/// `busfactory --devq submit` uses. The MCP tools check the workspace roots before they call it.
fn devq_pool(
    config: DevqConfig,
    flag: Option<&Path>,
    coordinator: Option<&str>,
) -> Result<Devq, DevqError> {
    HttpClient::connect(&config)?;
    let client: Arc<dyn DevqClient> = Arc::new(ReloadingClient::new(flag, coordinator));
    let (pool, settings) = (client.clone(), config.clone());
    Ok(Devq {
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
