use busfactory_core::driver::{DefSource, Scope};
use busfactory_core::{BusfactoryError, DriverDef};
use serde_json::{json, Value};
use sha2::{Digest, Sha256};

use crate::cli::{Global, RunArgs};
use crate::start::Start;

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

const PARTS: [(&str, &str); 6] = [
    (
        "config",
        "the config or the project settings (or which config file is read)",
    ),
    (
        "driver",
        "a driver definition (or where it is found, or what trust leaves of it)",
    ),
    ("cases", "the eval cases or their scripts"),
    ("route", "the route file or where it is found"),
    ("journey", "the journey's saved plan or input"),
    ("script", "the script"),
];

pub(crate) fn changed(expected: &str, ours: &str) -> Vec<&'static str> {
    let parts = |text: &str| -> std::collections::BTreeMap<String, String> {
        text.split(';')
            .filter_map(|part| part.split_once('='))
            .map(|(k, v)| (k.to_owned(), v.to_owned()))
            .collect()
    };
    let (theirs, ours) = (parts(expected), parts(ours));
    PARTS
        .into_iter()
        .filter(|(key, _)| theirs.get(*key) != ours.get(*key))
        .map(|(_, what)| what)
        .collect()
}

pub(crate) fn refuse_if_changed(
    expected: &str,
    fingerprint: &str,
    nothing: &str,
) -> Result<(), BusfactoryError> {
    let moved = changed(expected, fingerprint);
    if moved.is_empty() {
        return Ok(());
    }
    Err(BusfactoryError::Usage(format!(
        "changed since you approved: {}. {nothing}",
        moved.join(", ")
    )))
}

pub(crate) fn config_part(start: &Start) -> String {
    let text = |path: &std::path::Path| {
        start
            .loaded
            .texts
            .iter()
            .find(|(p, _)| p == path)
            .map_or(String::new(), |(_, text)| text.clone())
    };
    sha(&[
        start.config_file.to_string_lossy().as_bytes(),
        text(&start.config_file).as_bytes(),
        text(&start.settings_file).as_bytes(),
    ])
}

pub(crate) fn drivers_part(start: &Start) -> String {
    let digests: Vec<String> = start
        .drivers
        .drivers
        .values()
        .map(|def| driver_part(def).1)
        .collect();
    sha(&digests.iter().map(String::as_bytes).collect::<Vec<_>>())
}

pub(crate) fn script_part(script: Option<&str>) -> String {
    sha(&[script.unwrap_or_default().as_bytes()])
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

pub(crate) fn gate(
    start: &Start,
    g: &Global,
    args: &RunArgs,
) -> Result<Option<u8>, BusfactoryError> {
    if !g.plan && g.expect.is_none() {
        return Ok(None);
    }
    let lead = g.driver.clone().unwrap_or_else(|| "lead".to_owned());
    let lead_def = start
        .drivers
        .drivers
        .iter()
        .find(|(name, _)| name.as_str() == lead)
        .map(|(_, def)| def)
        .ok_or_else(|| BusfactoryError::UnknownDriver(lead.clone()))?;

    let mut route_digest = String::new();
    let mut route_plan = Value::Null;
    if let Some(name) = &args.route {
        let listed = start
            .routes
            .iter()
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
            let def = start
                .drivers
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

    let journey_digest = start.saved.as_ref().map_or(String::new(), |saved| {
        sha(&[
            saved.id.to_string().as_bytes(),
            sorted_json(&saved.plan).as_bytes(),
            args.prompt.as_deref().unwrap_or_default().as_bytes(),
        ])
    });
    let fingerprint = format!(
        "config={};driver={};route={route_digest};journey={journey_digest};script={}",
        config_part(start),
        drivers_part(start),
        script_part(start.script.as_deref()),
    );
    if g.plan {
        println!(
            "{}",
            json!({
                "lead": summary(lead_def),
                "route": route_plan,
                "journey": start.saved.as_ref().map(|s| json!({
                    "id": s.id,
                    "input_bytes": args.prompt.as_deref().map_or(0, str::len),
                })),
                "config": start.config_file,
                "config_hooks": serde_json::to_value(&start.loaded.config.hooks.events).unwrap_or_default(),
                "fingerprint": fingerprint,
            })
        );
        return Ok(Some(0));
    }
    if let Some(expected) = &g.expect {
        refuse_if_changed(expected, &fingerprint, "Nothing was started")?;
    }
    Ok(None)
}
