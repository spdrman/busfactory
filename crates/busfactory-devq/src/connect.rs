use std::collections::BTreeSet;
use std::path::{Path, PathBuf};

use async_trait::async_trait;
use busfactory_devq_core::config::DevqConfig;
use busfactory_devq_core::defaults::PoolDefaults;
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

fn parse(text: &str, what: &str) -> Result<toml_edit::DocumentMut, DevqError> {
    text.parse().map_err(|e| invalid(format!("{what}: {e}")))
}

fn section<'a>(parent: &'a mut toml_edit::Table, key: &str) -> &'a mut toml_edit::Table {
    if !parent.get(key).is_some_and(toml_edit::Item::is_table) {
        parent.insert(key, toml_edit::Item::Table(toml_edit::Table::new()));
    }
    match parent.get_mut(key) {
        Some(toml_edit::Item::Table(t)) => t,
        _ => unreachable!(),
    }
}

pub fn client_config(devq_config: &str, setup: &ClientSetup) -> Result<String, DevqError> {
    let mut doc = parse(devq_config, "devq config")?;
    let client = section(doc.as_table_mut(), "client");
    client.insert("url", toml_edit::value(setup.url.clone()));
    client.insert(
        "token_file",
        toml_edit::value(setup.token_file.to_string_lossy().into_owned()),
    );
    if let Some(ca) = &setup.ca_file {
        client.insert(
            "ca_file",
            toml_edit::value(ca.to_string_lossy().into_owned()),
        );
    }
    let out = doc.to_string();
    DevqConfig::parse(&out)?;
    Ok(out)
}

pub fn routes_config(
    busfactory_config: &str,
    defaults: &PoolDefaults,
) -> Result<String, DevqError> {
    let mut doc = parse(busfactory_config, "busfactory config")?;
    let tools = section(doc.as_table_mut(), "tools");

    let mut routes = match tools.remove("devq_route") {
        Some(toml_edit::Item::ArrayOfTables(existing)) => existing,
        Some(toml_edit::Item::Value(toml_edit::Value::Array(inline))) => {
            let mut kept = toml_edit::ArrayOfTables::new();
            for value in inline.iter() {
                if let Some(table) = value.as_inline_table() {
                    kept.push(table.clone().into_table());
                }
            }
            kept
        }
        _ => toml_edit::ArrayOfTables::new(),
    };
    let ours = |route: &toml_edit::Table| {
        let pattern = route.get("match").and_then(toml_edit::Item::as_str);
        defaults
            .routes
            .iter()
            .any(|d| Some(d.pattern.as_str()) == pattern)
    };
    let mut at = 0;
    while at < routes.len() {
        if routes.get(at).is_some_and(ours) {
            routes.remove(at);
        } else {
            at += 1;
        }
    }
    for route in &defaults.routes {
        let mut entry = toml_edit::Table::new();
        entry.insert("match", toml_edit::value(route.pattern.clone()));
        entry.insert("profile", toml_edit::value(route.profile.clone()));
        routes.push(entry);
    }
    tools.insert("devq_route", toml_edit::Item::ArrayOfTables(routes));

    let mut local = match tools.remove("devq_local") {
        Some(toml_edit::Item::Value(toml_edit::Value::Array(existing))) => existing,
        _ => toml_edit::Array::new(),
    };
    for pattern in &defaults.local {
        if !local.iter().any(|v| v.as_str() == Some(pattern)) {
            local.push(pattern.as_str());
        }
    }
    tools.insert("devq_local", toml_edit::value(local));

    Ok(doc.to_string())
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
    let refuse = |why: String, rows: Vec<Row>| Failure {
        why,
        rows,
        rolled_back: false,
    };

    let devq_text = client_config(original_devq.as_deref().unwrap_or_default(), setup)
        .map_err(|e| refuse(e.message, Vec::new()))?;
    let busfactory_text =
        routes_config(original_busfactory.as_deref().unwrap_or_default(), defaults)
            .map_err(|e| refuse(e.message, Vec::new()))?;
    for (path, text) in [
        (&files.devq, &devq_text),
        (&files.busfactory, &busfactory_text),
    ] {
        if let Some(dir) = path.parent() {
            let _ = std::fs::create_dir_all(dir);
        }
        std::fs::write(path, text)
            .map_err(|e| refuse(format!("{}: {e}", path.display()), Vec::new()))?;
    }

    let fail = |why: String, rows: Vec<Row>| {
        let devq_back = restore(&files.devq, &original_devq);
        let busfactory_back = restore(&files.busfactory, &original_busfactory);
        Failure {
            why,
            rows,
            rolled_back: devq_back && busfactory_back,
        }
    };

    if let Err(why) = check.doctor().await {
        return Err(fail(format!("doctor --devq failed: {why}"), Vec::new()));
    }
    let workers = match check.workers().await {
        Ok(workers) if workers.is_empty() => {
            return Err(fail("the pool has no workers".into(), Vec::new()))
        }
        Ok(workers) => workers,
        Err(why) => {
            return Err(fail(
                format!("the workers could not be listed: {why}"),
                Vec::new(),
            ))
        }
    };

    let stamp = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_nanos())
        .unwrap_or_default();
    let mut rows = Vec::new();
    for arch in [Arch::Amd64, Arch::Arm64] {
        let nodes: Vec<&String> = workers
            .iter()
            .filter(|(_, a)| *a == arch)
            .map(|(n, _)| n)
            .collect();
        if nodes.is_empty() {
            continue;
        }
        let names: Vec<String> = nodes.iter().map(|n| (*n).clone()).collect();
        let (seen, detail) = check
            .spread(arch, &names, &format!("connect-{}-{stamp}", arch.as_str()))
            .await;
        for node in nodes {
            let ran = seen.contains(node);
            rows.push(Row {
                node: node.clone(),
                arch,
                ran,
                detail: if ran {
                    "ran a throw-away job".into()
                } else {
                    detail.clone()
                },
            });
        }
    }

    let missing: Vec<&str> = rows
        .iter()
        .filter(|r| !r.ran)
        .map(|r| r.node.as_str())
        .collect();
    if missing.is_empty() {
        Ok(rows)
    } else {
        let reason = rows
            .iter()
            .find(|r| !r.ran && !r.detail.is_empty())
            .map(|r| format!(": {}", r.detail))
            .unwrap_or_default();
        Err(fail(
            format!("no throw-away job ran on {}{reason}", missing.join(", ")),
            rows,
        ))
    }
}
