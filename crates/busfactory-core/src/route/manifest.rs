//! The reproducibility manifest (#283, spec section 4.3) and the comparison of two plans.
//!
//! `journey_manifest` pins everything a journey starts from: the compiled plan's hash and versions, the
//! task input (by hash only), the busfactory build, the host, the runtimes, the routing decisions and
//! the repository. A value nobody knows yet is written as `{"unknown": "<why>"}` and one that does
//! not apply as `{"not_applicable": "<why>"}`, never as an empty string or a guess.

use std::collections::BTreeSet;

use serde::Serialize;
use serde_json::{json, Map, Value};

use super::compile::content_hash;

pub const JOURNEY_MANIFEST_VERSION: u32 = 2;

/// What the caller knows about the journey that is about to start. Each `Err` says why a value is
/// not known.
#[derive(Clone, Debug)]
pub struct JourneyFacts {
    /// The task input; only its hash and length go into the manifest.
    pub input: Option<String>,
    pub busfactory_version: String,
    pub os: String,
    pub arch: String,
    pub base_commit: Result<String, String>,
    pub dirty: Result<bool, String>,
    /// The names of the environment variables (never a value).
    pub env_names: Vec<String>,
    /// The per-journey budgets in force (`max_turns`, ...).
    pub budgets: Value,
    /// The recorded run this one executes again (#314). A rerun is a new journey, never a replay.
    pub rerun_of: Option<String>,
}

/// One difference between two plans: where, and the value on each side (`null` for absent).
#[derive(Clone, PartialEq, Debug, Serialize)]
pub struct Change {
    pub path: String,
    pub a: Value,
    pub b: Value,
}

fn known(v: impl Into<Value>) -> Value {
    json!({ "value": v.into() })
}

fn unknown(why: &str) -> Value {
    json!({ "unknown": why })
}

fn not_applicable(why: &str) -> Value {
    json!({ "not_applicable": why })
}

/// The `journey-manifest.json` for a journey of `plan`.
pub fn journey_manifest(plan: &Value, facts: &JourneyFacts) -> Value {
    let empty = Vec::new();
    let stops = plan["stops"].as_array().unwrap_or(&empty);
    let pinned: Vec<Value> = stops
        .iter()
        .map(|s| {
            json!({
                "key": s["key"],
                "prompt_sha256": s["prompt"]["sha256"],
                "driver_sha256": s["driver_sha256"],
                "runtime": s["runtime"],
                "mode": s["mode"],
            })
        })
        .collect();
    let models: Vec<Value> = stops
        .iter()
        .map(|s| {
            let configured = &plan["drivers"][s["driver"].as_str().unwrap_or_default()]["model"];
            json!({
                "stop": s["key"],
                "configured": known(configured.clone()),
                "reported": unknown("only what the runtime reports during a journey counts, and nothing has journey"),
            })
        })
        .collect();
    let runtimes: Vec<Value> = plan["runtimes"]
        .as_object()
        .map(|m| {
            m.iter()
                .map(|(id, info)| {
                    let (executable, version) = if id == "busfactory" {
                        (known("busfactory (this binary)"), known(facts.busfactory_version.clone()))
                    } else {
                        (
                            unknown("found and probed when a journey launches it (#282), not guessed before"),
                            unknown("probed when a journey launches it (#282)"),
                        )
                    };
                    json!({
                        "id": id,
                        "status": info["status"],
                        "capabilities": info["capabilities"],
                        "executable": executable,
                        "version": version,
                        "extension_version": if id == "busfactory" {
                            not_applicable("built in, no provider extension")
                        } else {
                            unknown("the extension host reports it when a journey launches it")
                        },
                    })
                })
                .collect()
        })
        .unwrap_or_default();
    let (sha, bytes) = match &facts.input {
        Some(text) => (known(content_hash(text)), known(text.len())),
        None => {
            let why = "no task input was given";
            (unknown(why), unknown(why))
        }
    };
    let mut names = facts.env_names.clone();
    names.sort();
    names.dedup();
    let worktree = stops.iter().any(|s| s["isolation"] == "git_worktree");
    json!({
        "kind": "busfactory.journey-manifest",
        "manifest_version": JOURNEY_MANIFEST_VERSION,
        "trace_schema_version": unknown("the trace store (#282) sets it when the journey is recorded"),
        "route": {
            "name": plan["route"]["name"],
            "revision": match plan["route"]["revision"].as_str() {
                Some(r) => known(r),
                None => not_applicable("the route has no revision"),
            },
            "plan_hash": plan["plan_hash"],
            "source_sha256": plan["route"]["source_sha256"],
        },
        "stops": pinned,
        "task_input": { "sha256": sha, "bytes": bytes },
        "busfactory": { "version": known(facts.busfactory_version.clone()) },
        "host": { "os": known(facts.os.clone()), "arch": known(facts.arch.clone()) },
        "runtimes": runtimes,
        "models": models,
        "jev": {
            "policy_revision": known(plan["jev"]["policy_revision"].clone()),
            "decisions": plan["jev"]["decisions"],
        },
        "repository": {
            "base_commit": match &facts.base_commit {
                Ok(c) => known(c.clone()),
                Err(why) => unknown(why),
            },
            "dirty_before": match &facts.dirty {
                Ok(d) => known(*d),
                Err(why) => unknown(why),
            },
            "dirty_after": unknown("known when the journey ends"),
            "worktree_id": if worktree {
                unknown("a worktree is made when the attempt starts (#290)")
            } else {
                not_applicable("no stop asks for a worktree")
            },
        },
        "environment": {
            "variable_names": names,
            "fingerprint": content_hash(&names.join("\n")),
        },
        "budgets": facts.budgets,
        "approvals": {
            "required_for": plan["approvals"]["required_for"],
            "outcomes": unknown("decided while the journey goes"),
        },
        "execution": {
            "runnable_now": plan["runnable_now"],
            "rerun_of": match &facts.rerun_of {
                Some(journey) => known(journey.clone()),
                None => not_applicable("not a rerun"),
            },
            "attempt_id": unknown("the trace store (#282) assigns it when the attempt starts"),
            "started_at": unknown("the journey has not started"),
            "ended_at": unknown("the journey has not ended"),
        },
        "artifacts": unknown("hashed as the journey produces them"),
        "provider_session_id": not_applicable(
            "busfactory does not keep vendor session ids before #282 decides they may be kept"
        ),
    })
}

fn walk(path: &str, a: &Value, b: &Value, out: &mut Vec<Change>) {
    if a == b {
        return;
    }
    match (a.as_object(), b.as_object()) {
        (Some(ma), Some(mb)) => {
            let keys: BTreeSet<&String> = ma.keys().chain(mb.keys()).collect();
            for k in keys {
                let at = if path.is_empty() {
                    k.clone()
                } else {
                    format!("{path}.{k}")
                };
                walk(
                    &at,
                    ma.get(k).unwrap_or(&Value::Null),
                    mb.get(k).unwrap_or(&Value::Null),
                    out,
                );
            }
        }
        _ => out.push(Change {
            path: path.to_owned(),
            a: a.clone(),
            b: b.clone(),
        }),
    }
}

/// Every difference between two plans. Stops are matched by key and connections by their ends and
/// kind, so a stop moved in the file is not a change and a renamed one is.
pub fn diff(a: &Value, b: &Value) -> Vec<Change> {
    /// `plan` with its lists that have an identity turned into maps keyed by it: stops by key, connections
    /// by kind and ends, decisions by stop.
    fn keyed(plan: &Value) -> Value {
        let mut v = plan.clone();
        let by = |list: &Value, key: &dyn Fn(&Value) -> String| -> Value {
            match list.as_array() {
                Some(items) => Value::Object(
                    items
                        .iter()
                        .map(|x| (key(x), x.clone()))
                        .collect::<Map<_, _>>(),
                ),
                None => list.clone(),
            }
        };
        let text = |v: &Value| v.as_str().map_or_else(|| v.to_string(), str::to_owned);
        if let Some(m) = v.as_object_mut() {
            if let Some(stops) = m.get("stops") {
                let stops = by(stops, &|s| text(&s["key"]));
                m.insert("stops".into(), stops);
            }
            if let Some(connections) = m.get("connections") {
                let connections = by(connections, &|e| {
                    let via = e
                        .get("via")
                        .map(|v| format!(" via {}", text(v)))
                        .unwrap_or_default();
                    format!(
                        "{} {} -> {}{via}",
                        text(&e["kind"]),
                        text(&e["from"]),
                        text(&e["to"])
                    )
                });
                m.insert("connections".into(), connections);
            }
            if let Some(jev) = m.get_mut("jev").and_then(Value::as_object_mut) {
                if let Some(d) = jev.get("decisions") {
                    let d = by(d, &|x| text(&x["stop"]));
                    jev.insert("decisions".into(), d);
                }
            }
        }
        v
    }
    let mut out = Vec::new();
    walk("", &keyed(a), &keyed(b), &mut out);
    out
}
