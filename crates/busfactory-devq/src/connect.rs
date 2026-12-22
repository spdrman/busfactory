use std::collections::BTreeSet;
use std::path::{Path, PathBuf};

use async_trait::async_trait;
use busfactory_devq_core::defaults::PoolDefaults;
use busfactory_devq_core::config::DevqConfig;
use busfactory_devq_core::error::{DevqError, ErrorCode};
use busfactory_devq_core::worker::Arch;

pub struct ClientSetup {
    pub url: String,
    pub token_file: PathBuf,
    pub ca_file: Option<PathBuf>,
}

pub struct Files {
    pub devq: PathBuf,
    pub busfactory: PathBuf,
}

#[derive(Clone, Debug)]
pub struct Row {
    pub node: String,
    pub arch: Arch,
    pub ran: bool,
    pub detail: String,
}

#[derive(Debug)]
pub struct Failure {
    pub why: String,
    pub rows: Vec<Row>,
    pub rolled_back: bool,
}

#[async_trait]
pub trait Check: Send + Sync {
    async fn doctor(&self) -> Result<(), String>;
    async fn workers(&self) -> Result<Vec<(String, Arch)>, String>;
    async fn probe(&self, arch: Arch, key: &str) -> Result<String, String>;

    async fn spread(&self, arch: Arch, nodes: &[String], key: &str) -> (BTreeSet<String>, String) {
        let mut seen = BTreeSet::new();
        for attempt in 0..nodes.len() * 2 + 2 {
            if nodes.iter().all(|n| seen.contains(n)) {
                break;
            }
            match self.probe(arch, &format!("{key}-{attempt}")).await {
                Ok(node) => {
                    seen.insert(node);
                }
                Err(why) => return (seen, why),
            }
        }
        (seen, String::new())
    }
}

fn invalid(message: String) -> DevqError {
    DevqError::new(ErrorCode::InvalidConfig, message)
}

fn parse(text: &str, what: &str) -> Result<toml::Table, DevqError> {
    text.parse().map_err(|e| invalid(format!("{what}: {e}")))
}

fn section<'a>(table: &'a mut toml::Table, key: &str) -> &'a mut toml::Table {
    let entry = table
        .entry(key)
        .or_insert_with(|| toml::Value::Table(toml::Table::new()));
    if !entry.is_table() {
        *entry = toml::Value::Table(toml::Table::new());
    }
    match entry {
        toml::Value::Table(t) => t,
        _ => unreachable!(),
    }
}

pub fn client_config(devq_config: &str, setup: &ClientSetup) -> Result<String, DevqError> {
    let mut table = parse(devq_config, "devq config")?;
    let client = section(&mut table, "client");
    client.insert("url".into(), setup.url.clone().into());
    client.insert("token_file".into(), setup.token_file.to_string_lossy().into_owned().into());
    if let Some(ca) = &setup.ca_file {
        client.insert("ca_file".into(), ca.to_string_lossy().into_owned().into());
    }
    let out = toml::to_string_pretty(&table).map_err(|e| invalid(e.to_string()))?;
    DevqConfig::parse(&out)?;
    Ok(out)
}

pub fn routes_config(busfactory_config: &str, defaults: &PoolDefaults) -> Result<String, DevqError> {
    let mut table = parse(busfactory_config, "busfactory config")?;
    let tools = section(&mut table, "tools");

    let mut routes: Vec<toml::Value> = match tools.remove("devq_route") {
        Some(toml::Value::Array(existing)) => existing,
        _ => Vec::new(),
    };
    routes.retain(|route| {
        let pattern = route.get("match").and_then(toml::Value::as_str);
        !defaults.routes.iter().any(|d| Some(d.pattern.as_str()) == pattern)
    });
    for route in &defaults.routes {
        let mut entry = toml::Table::new();
        entry.insert("match".into(), route.pattern.clone().into());
        entry.insert("profile".into(), route.profile.clone().into());
        routes.push(entry.into());
    }
    tools.insert("devq_route".into(), routes.into());

    let mut local: Vec<toml::Value> = match tools.remove("devq_local") {
        Some(toml::Value::Array(existing)) => existing,
        _ => Vec::new(),
    };
    for pattern in &defaults.local {
        if !local.iter().any(|v| v.as_str() == Some(pattern)) {
            local.push(pattern.clone().into());
        }
    }
    tools.insert("devq_local".into(), local.into());

    toml::to_string_pretty(&table).map_err(|e| invalid(e.to_string()))
}

fn restore(path: &Path, original: &Option<String>) -> bool {
    match original {
        Some(text) => std::fs::write(path, text).is_ok(),
        None => !path.exists() || std::fs::remove_file(path).is_ok(),
    }
}

pub async fn apply(
    files: &Files,
    defaults: &PoolDefaults,
    setup: &ClientSetup,
    check: &dyn Check,
) -> Result<Vec<Row>, Failure> {
    let original_devq = std::fs::read_to_string(&files.devq).ok();
    let original_busfactory = std::fs::read_to_string(&files.busfactory).ok();
    let refuse = |why: String, rows: Vec<Row>| Failure { why, rows, rolled_back: false };

    let devq_text = client_config(original_devq.as_deref().unwrap_or_default(), setup).map_err(|e| refuse(e.message, Vec::new()))?;
    let busfactory_text =
        routes_config(original_busfactory.as_deref().unwrap_or_default(), defaults).map_err(|e| refuse(e.message, Vec::new()))?;
    for (path, text) in [(&files.devq, &devq_text), (&files.busfactory, &busfactory_text)] {
        if let Some(dir) = path.parent() {
            let _ = std::fs::create_dir_all(dir);
        }
        std::fs::write(path, text).map_err(|e| refuse(format!("{}: {e}", path.display()), Vec::new()))?;
    }

    let fail = |why: String, rows: Vec<Row>| {
        let devq_back = restore(&files.devq, &original_devq);
        let busfactory_back = restore(&files.busfactory, &original_busfactory);
        Failure { why, rows, rolled_back: devq_back && busfactory_back }
    };

    if let Err(why) = check.doctor().await {
        return Err(fail(format!("doctor --devq failed: {why}"), Vec::new()));
    }
    let workers = match check.workers().await {
        Ok(workers) if workers.is_empty() => return Err(fail("the pool has no workers".into(), Vec::new())),
        Ok(workers) => workers,
        Err(why) => return Err(fail(format!("the workers could not be listed: {why}"), Vec::new())),
    };

    let stamp = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_nanos())
        .unwrap_or_default();
    let mut rows = Vec::new();
    for arch in [Arch::Amd64, Arch::Arm64] {
        let nodes: Vec<&String> = workers.iter().filter(|(_, a)| *a == arch).map(|(n, _)| n).collect();
        if nodes.is_empty() {
            continue;
        }
        let names: Vec<String> = nodes.iter().map(|n| (*n).clone()).collect();
        let (seen, detail) = check.spread(arch, &names, &format!("connect-{}-{stamp}", arch.as_str())).await;
        for node in nodes {
            let ran = seen.contains(node);
            rows.push(Row {
                node: node.clone(),
                arch,
                ran,
                detail: if ran { "ran a throw-away job".into() } else { detail.clone() },
            });
        }
    }

    let missing: Vec<&str> = rows.iter().filter(|r| !r.ran).map(|r| r.node.as_str()).collect();
    if missing.is_empty() {
        Ok(rows)
    } else {
        let reason = rows.iter().find(|r| !r.ran && !r.detail.is_empty()).map(|r| format!(": {}", r.detail)).unwrap_or_default();
        Err(fail(format!("no throw-away job ran on {}{reason}", missing.join(", ")), rows))
    }
}
