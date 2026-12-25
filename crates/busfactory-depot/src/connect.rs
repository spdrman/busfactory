use std::collections::BTreeSet;
use std::path::{Path, PathBuf};

use async_trait::async_trait;
use busfactory_depot_core::bus::Arch;
use busfactory_depot_core::config::DepotConfig;
use busfactory_depot_core::defaults::FleetDefaults;
use busfactory_depot_core::error::{DepotError, ErrorCode};

pub struct ClientSetup {
    pub url: String,
    pub token_file: PathBuf,
    pub ca_file: Option<PathBuf>,
}

pub struct Files {
    pub depot: PathBuf,
    pub busfactory: PathBuf,
}

#[derive(Clone, Debug)]
pub struct Row {
    pub bus: String,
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
    async fn buses(&self) -> Result<Vec<(String, Arch)>, String>;
    async fn probe(&self, arch: Arch, key: &str) -> Result<String, String>;

    async fn spread(&self, arch: Arch, buses: &[String], key: &str) -> (BTreeSet<String>, String) {
        let mut seen = BTreeSet::new();
        for trip in 0..buses.len() * 2 + 2 {
            if buses.iter().all(|n| seen.contains(n)) {
                break;
            }
            match self.probe(arch, &format!("{key}-{trip}")).await {
                Ok(bus) => {
                    seen.insert(bus);
                }
                Err(why) => return (seen, why),
            }
        }
        (seen, String::new())
    }
}

fn invalid(message: String) -> DepotError {
    DepotError::new(ErrorCode::InvalidConfig, message)
}

fn parse(text: &str, what: &str) -> Result<toml_edit::DocumentMut, DepotError> {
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

pub fn client_config(depot_config: &str, setup: &ClientSetup) -> Result<String, DepotError> {
    let mut doc = parse(depot_config, "depot config")?;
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
    DepotConfig::parse(&out)?;
    Ok(out)
}

pub fn switchboard_rules_config(
    busfactory_config: &str,
    defaults: &FleetDefaults,
) -> Result<String, DepotError> {
    let mut doc = parse(busfactory_config, "busfactory config")?;
    let tools = section(doc.as_table_mut(), "tools");

    let mut switchboard_rules = match tools.remove("depot_switchboard") {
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
    let ours = |switchboard_rule: &toml_edit::Table| {
        let pattern = switchboard_rule
            .get("match")
            .and_then(toml_edit::Item::as_str);
        defaults
            .switchboard_rules
            .iter()
            .any(|d| Some(d.pattern.as_str()) == pattern)
    };
    let mut at = 0;
    while at < switchboard_rules.len() {
        if switchboard_rules.get(at).is_some_and(ours) {
            switchboard_rules.remove(at);
        } else {
            at += 1;
        }
    }
    for switchboard_rule in &defaults.switchboard_rules {
        let mut entry = toml_edit::Table::new();
        entry.insert("match", toml_edit::value(switchboard_rule.pattern.clone()));
        entry.insert(
            "profile",
            toml_edit::value(switchboard_rule.profile.clone()),
        );
        switchboard_rules.push(entry);
    }
    tools.insert(
        "depot_switchboard",
        toml_edit::Item::ArrayOfTables(switchboard_rules),
    );

    let mut local = match tools.remove("depot_local") {
        Some(toml_edit::Item::Value(toml_edit::Value::Array(existing))) => existing,
        _ => toml_edit::Array::new(),
    };
    for pattern in &defaults.local {
        if !local.iter().any(|v| v.as_str() == Some(pattern)) {
            local.push(pattern.as_str());
        }
    }
    tools.insert("depot_local", toml_edit::value(local));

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
    defaults: &FleetDefaults,
    setup: &ClientSetup,
    check: &dyn Check,
) -> Result<Vec<Row>, Failure> {
    let original_depot = std::fs::read_to_string(&files.depot).ok();
    let original_busfactory = std::fs::read_to_string(&files.busfactory).ok();
    let refuse = |why: String, rows: Vec<Row>| Failure {
        why,
        rows,
        rolled_back: false,
    };

    let depot_text = client_config(original_depot.as_deref().unwrap_or_default(), setup)
        .map_err(|e| refuse(e.message, Vec::new()))?;
    let busfactory_text =
        switchboard_rules_config(original_busfactory.as_deref().unwrap_or_default(), defaults)
            .map_err(|e| refuse(e.message, Vec::new()))?;
    for (path, text) in [
        (&files.depot, &depot_text),
        (&files.busfactory, &busfactory_text),
    ] {
        if let Some(dir) = path.parent() {
            let _ = std::fs::create_dir_all(dir);
        }
        std::fs::write(path, text)
            .map_err(|e| refuse(format!("{}: {e}", path.display()), Vec::new()))?;
    }

    let fail = |why: String, rows: Vec<Row>| {
        let depot_back = restore(&files.depot, &original_depot);
        let busfactory_back = restore(&files.busfactory, &original_busfactory);
        Failure {
            why,
            rows,
            rolled_back: depot_back && busfactory_back,
        }
    };

    if let Err(why) = check.doctor().await {
        return Err(fail(format!("doctor --depot failed: {why}"), Vec::new()));
    }
    let buses = match check.buses().await {
        Ok(buses) if buses.is_empty() => {
            return Err(fail("the fleet has no buses".into(), Vec::new()))
        }
        Ok(buses) => buses,
        Err(why) => {
            return Err(fail(
                format!("the buses could not be listed: {why}"),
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
        let buses: Vec<&String> = buses
            .iter()
            .filter(|(_, a)| *a == arch)
            .map(|(n, _)| n)
            .collect();
        if buses.is_empty() {
            continue;
        }
        let names: Vec<String> = buses.iter().map(|n| (*n).clone()).collect();
        let (seen, detail) = check
            .spread(arch, &names, &format!("connect-{}-{stamp}", arch.as_str()))
            .await;
        for bus in buses {
            let ran = seen.contains(bus);
            rows.push(Row {
                bus: bus.clone(),
                arch,
                ran,
                detail: if ran {
                    "ran a throw-away passenger".into()
                } else {
                    detail.clone()
                },
            });
        }
    }

    let missing: Vec<&str> = rows
        .iter()
        .filter(|r| !r.ran)
        .map(|r| r.bus.as_str())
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
            format!(
                "no throw-away passenger ran on {}{reason}",
                missing.join(", ")
            ),
            rows,
        ))
    }
}
