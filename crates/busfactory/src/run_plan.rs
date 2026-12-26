use busfactory_core::driver::{DefSource, Scope};
use busfactory_core::persist::paths::project_dir;
use busfactory_core::{route, BusfactoryError, DriverDef};
use serde_json::{json, Value};
use sha2::{Digest, Sha256};

use crate::cli::{Global, RunArgs};
use crate::driver_cmd::Env;

pub(crate) fn sha(parts: &[&[u8]]) -> String {
    let mut hasher = Sha256::new();
    for part in parts {
        hasher.update((part.len() as u64).to_le_bytes());
        hasher.update(part);
    }
    format!("{:x}", hasher.finalize())
}

pub(crate) fn sorted_json(v: &Value) -> String {
    fn order(v: &Value) -> Value {
        match v {
            Value::Object(m) => Value::Object(
                m.iter()
                    .collect::<std::collections::BTreeMap<_, _>>()
                    .into_iter()
                    .map(|(k, v)| (k.clone(), order(v)))
                    .collect(),
            ),
            Value::Array(a) => Value::Array(a.iter().map(order).collect()),
            other => other.clone(),
        }
    }
    order(v).to_string()
}

pub(crate) fn scope_name(source: &DefSource) -> &'static str {
    match &source.scope {
        Scope::Project => "project",
        Scope::User => "user",
        Scope::Extra(_) => "extra_dirs",
        Scope::Builtin => "built-in",
        Scope::Cli => "inline",
    }
}

pub(crate) fn changed(expected: &str, ours: &str) -> Vec<&'static str> {
    let parts = |text: &str| -> std::collections::BTreeMap<String, String> {
        text.split(';')
            .filter_map(|part| part.split_once('='))
            .map(|(k, v)| (k.to_owned(), v.to_owned()))
            .collect()
    };
    let (theirs, ours) = (parts(expected), parts(ours));
    [
        (
            "config",
            "the config or the project settings (or which config file is read)",
        ),
        (
            "driver",
            "a driver definition (or where it is found, or what trust leaves of it)",
        ),
        ("cases", "the eval cases"),
        ("route", "the route file or where it is found"),
    ]
    .into_iter()
    .filter(|(key, _)| theirs.get(*key) != ours.get(*key))
    .map(|(_, what)| what)
    .collect()
}

pub(crate) fn config_part(env: &Env) -> (String, std::path::PathBuf) {
    let config_file = env.paths.config_file();
    let settings = project_dir(&env.cwd).join("settings.toml");
    let read = |path: &std::path::Path| std::fs::read(path).unwrap_or_default();
    (
        sha(&[
            config_file.to_string_lossy().as_bytes(),
            &read(&config_file),
            &read(&settings),
        ]),
        config_file,
    )
}

pub(crate) fn driver_part(def: &DriverDef) -> (Value, String) {
    let definition = busfactory_core::driver::def::to_json(def);
    let digest = sha(&[
        scope_name(&def.source).as_bytes(),
        def.source
            .path
            .as_deref()
            .map_or(String::new(), |p| p.display().to_string())
            .as_bytes(),
        sorted_json(&definition).as_bytes(),
    ]);
    (definition, digest)
}

pub(crate) fn summary(def: &DriverDef) -> Value {
    let (definition, _) = driver_part(def);
    json!({
        "name": def.name.as_str(),
        "built_in": def.source.path.is_none(),
        "path": def.source.path,
        "scope": scope_name(&def.source),
        "model": definition["model"],
        "max_cost_usd": definition["max_cost_usd"],
        "done_when": definition["done_when"],
        "hooks": definition.get("hooks").cloned().unwrap_or(json!({})),
    })
}

pub(crate) fn pause_after_compare() {
    #[cfg(debug_assertions)]
    if let Some(dir) = std::env::var_os("BUSFACTORY_PAUSE_AFTER_COMPARE") {
        use std::io::Write;
        let dir = std::path::PathBuf::from(dir);
        let said = std::fs::OpenOptions::new()
            .write(true)
            .open(dir.join("compared"));
        if let Ok(mut said) = said {
            let _ = said.write_all(b"x");
        }
        let _ = std::fs::read(dir.join("go"));
    }
}

pub(crate) fn gate(g: &mut Global, args: &RunArgs) -> Result<Option<u8>, BusfactoryError> {
    if !g.plan && g.expect.is_none() {
        return Ok(None);
    }
    let env = Env::load(g)?;
    let found = env.discover(g)?;
    let (config_digest, config_file) = config_part(&env);
    let mut every = Vec::new();
    let mut drivers_digest = Vec::new();
    for def in found.drivers.values() {
        let (definition, digest) = driver_part(def);
        drivers_digest.push(digest);
        every.push((def.name.as_str().to_owned(), definition));
    }
    let lead = g.driver.clone().unwrap_or_else(|| "lead".to_owned());
    let lead_def = found
        .drivers
        .iter()
        .find(|(name, _)| name.as_str() == lead)
        .map(|(_, def)| def)
        .ok_or_else(|| BusfactoryError::UnknownDriver(lead.clone()))?;

    let mut route_digest = String::new();
    let mut route_plan = Value::Null;
    if let Some(name) = &args.route {
        let dirs = route::dirs(&env.cwd, Some(&env.paths.config));
        let listed = route::list(&dirs)
            .into_iter()
            .find(|f| &f.name == name)
            .ok_or_else(|| {
                BusfactoryError::Usage(format!("no route named {name} (busfactory route list)"))
            })?;
        let text = listed.text.clone().unwrap_or_default();
        route_digest = sha(&[
            listed.path.to_string_lossy().as_bytes(),
            listed.scope.as_bytes(),
            text.as_bytes(),
        ]);
        let parsed = listed.trusted().map_err(BusfactoryError::Usage)?;
        let mut stops = Vec::new();
        for stop in &parsed.stops {
            let def = found
                .drivers
                .iter()
                .find(|(n, _)| **n == stop.driver)
                .map(|(_, d)| d);
            stops.push(json!({
                "stop": stop.key,
                "driver": def.map_or_else(
                    || json!({ "name": stop.driver.as_str(), "missing": true }),
                    summary,
                ),
                "gate": stop.gate,
                "model": stop.model,
            }));
        }
        route_plan = json!({
            "name": name,
            "path": listed.path,
            "scope": listed.source(),
            "stops": stops,
            "approvals": parsed.approvals.iter().map(|a| format!("{a:?}")).collect::<Vec<_>>(),
        });
    }

    let fingerprint = format!(
        "config={config_digest};driver={};route={route_digest}",
        sha(&drivers_digest
            .iter()
            .map(String::as_bytes)
            .collect::<Vec<_>>())
    );
    if g.plan {
        println!(
            "{}",
            json!({
                "lead": summary(lead_def),
                "route": route_plan,
                "journey": args.carry_on,
                "config": config_file,
                "fingerprint": fingerprint,
            })
        );
        return Ok(Some(0));
    }
    if let Some(expected) = &g.expect {
        let moved = changed(expected, &fingerprint);
        if !moved.is_empty() {
            return Err(BusfactoryError::Usage(format!(
                "changed since you approved: {}. Nothing was started",
                moved.join(", ")
            )));
        }
    }
    pause_after_compare();
    let inline: serde_json::Map<String, Value> = every.into_iter().collect();
    g.drivers = Some(Value::Object(inline).to_string());
    Ok(None)
}
