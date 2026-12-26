//! The tool and extension tools behind `--allow tools` (#477). `tool_*` act on the live session the
//! way `/tool` does at the keyboard, through the same registry, and what a client adds starts at
//! "ask" until the keyboard allows it. `extension_*` go through the store and the registry the CLI
//! uses, with the same checks; an install is verified and then left disabled for the keyboard to
//! enable. None of them takes a secret, and none can allow what it added.

use std::path::PathBuf;
use std::time::Instant;

use busfactory_core::attach::clean;
use busfactory_extension::package::Package;
use busfactory_extension::policy::Policy;
use busfactory_extension::registry::{Registry, Revocation};
use busfactory_extension::store::{Store, StoreError};
use busfactory_extension::version::exact;
use rmcp::model::{CallToolResult, Tool, ToolAnnotations};
use rmcp::ErrorData;
use serde_json::{json, Value};

use crate::limits::SESSION_CHANGES_PER_MINUTE;
use crate::{arguments, schema, text, Server, DRAFT_2020_12};

/// name, whether it changes anything, what it says it does.
const TOOLS: [(&str, bool, &str); 8] = [
    ("tool_add", true, "Add a CLI tool such as tea (the pattern bash(tea *)) to the live session, for named drivers or all of them, for this session or saved. It starts at ask: the next run can use it only after the person allows it at the keyboard (/tool allow)."),
    ("tool_list", false, "The tools added to the live session: pattern, drivers, whether the keyboard allowed it, who added it."),
    ("tool_remove", true, "Remove a tool added to the live session (and from the saved config when it was saved)."),
    ("extension_search", false, "Search the extension registry by id."),
    ("extension_install", true, "Install an extension from the registry (id or id@x.y.z). It is verified, then left disabled: the person enables it with busfactory extensions enable. No secret goes in the arguments."),
    ("extension_verify", false, "Re-check an installed extension against its recorded hash, the registry's revocations and the policy."),
    ("extension_update", true, "Update an installed extension to the newest version that passes. An escalation is refused: the person accepts those at the keyboard."),
    ("extension_remove", true, "Remove an installed extension."),
];

pub(crate) fn is_ours(name: &str) -> bool {
    TOOLS.iter().any(|(n, ..)| *n == name)
}

pub(crate) fn tools() -> Vec<Tool> {
    let string = json!({ "type": "string" });
    let list = json!({ "type": "array", "items": { "type": "string" } });
    let boolean = json!({ "type": "boolean" });
    let maybe = json!({ "type": ["string", "null"] });
    let row = json!({
        "type": "object",
        "properties": { "pattern": string, "description": string, "drivers": list, "grants": list, "saved": boolean, "via": maybe, "approved": boolean },
        "additionalProperties": false,
    });
    TOOLS
        .iter()
        .map(|(name, change, about)| {
            let (props, required): (Value, Vec<&str>) = match *name {
                "tool_add" => (
                    json!({ "pattern": string, "description": string, "drivers": list, "grants": list, "save": { "type": "boolean" } }),
                    vec!["pattern"],
                ),
                "tool_remove" => (json!({ "pattern": string }), vec!["pattern"]),
                "extension_search" => (json!({ "query": string }), vec!["query"]),
                "extension_install" => (json!({ "spec": string }), vec!["spec"]),
                "extension_verify" | "extension_update" | "extension_remove" => (json!({ "id": string }), vec!["id"]),
                _ => (json!({}), vec![]),
            };
            let out: Value = match *name {
                "tool_add" => json!({ "tool": row }),
                "tool_list" => json!({ "tools": { "type": "array", "items": row } }),
                "tool_remove" => json!({ "removed": string }),
                "extension_search" => json!({ "extensions": { "type": "array", "items": {
                    "type": "object",
                    "properties": { "id": string, "version": string, "hash": string, "path": string, "signature": { "type": "object" } },
                    "additionalProperties": false,
                } } }),
                "extension_install" => json!({ "id": string, "version": maybe, "hash": string, "verified": boolean, "enabled": boolean, "enable_with": string }),
                "extension_update" => json!({ "id": string, "version": maybe, "hash": string, "verified": boolean, "enabled": boolean }),
                "extension_verify" => json!({ "id": string, "ok": boolean, "version": string, "hash": string }),
                _ => json!({ "id": string, "removed": boolean }),
            };
            Tool::new(
                *name,
                *about,
                schema(json!({
                    "$schema": DRAFT_2020_12,
                    "type": "object",
                    "properties": props,
                    "required": required,
                    "additionalProperties": false,
                })),
            )
            .with_raw_output_schema(schema(json!({
                "$schema": DRAFT_2020_12,
                "type": "object",
                "properties": out,
                "additionalProperties": false,
            })))
            .with_annotations(
                ToolAnnotations::new().read_only(!change).destructive(*name == "tool_remove" || *name == "extension_remove").idempotent(!change).open_world(false),
            )
        })
        .collect()
}

/// What an install must leave behind: disabled before anything else can use it, verified, and gone
/// again if it does not verify.
fn settle_install(
    store: &Store,
    id: &str,
    revoked: &[Revocation],
    policy: &Policy,
) -> Result<Package, StoreError> {
    let settled = store
        .set_disabled(id, true)
        .and_then(|_| store.verify(id, revoked, policy));
    if settled.is_err() {
        // Best effort: nothing else is left to try, and the caller gets the first error.
        let _ = store.remove(id);
    }
    settled
}

impl Server {
    pub(crate) fn tools_tool(
        &self,
        name: &str,
        args: &Value,
        client: &str,
        now: Instant,
        session: &mut Option<String>,
    ) -> Result<CallToolResult, ErrorData> {
        if name.starts_with("extension_") {
            return self.extension_tool(name, args);
        }
        let request = match name {
            "tool_add" => {
                let m = arguments(
                    name,
                    args,
                    &["pattern"],
                    &["description", "drivers", "grants", "save"],
                )?;
                let mut r =
                    json!({ "op": "tool", "action": "add", "pattern": text(name, m, "pattern")? });
                if m.contains_key("description") {
                    r["description"] = json!(text(name, m, "description")?);
                }
                for k in ["drivers", "grants"] {
                    if let Some(v) = m.get(k) {
                        let ok = v.as_array().is_some_and(|a| a.iter().all(Value::is_string));
                        if !ok {
                            return Err(ErrorData::invalid_params(
                                format!("{name}: {k} must be an array of strings"),
                                None,
                            ));
                        }
                        r[k] = v.clone();
                    }
                }
                if let Some(v) = m.get("save") {
                    r["save"] = json!(v.as_bool().ok_or_else(|| ErrorData::invalid_params(
                        format!("{name}: save must be a boolean"),
                        None
                    ))?);
                }
                r
            }
            "tool_remove" => {
                let m = arguments(name, args, &["pattern"], &[])?;
                json!({ "op": "tool", "action": "remove", "pattern": text(name, m, "pattern")? })
            }
            _ => {
                arguments(name, args, &[], &[])?;
                json!({ "op": "tool", "action": "list" })
            }
        };
        let Some(link) = self.session.as_ref() else {
            return Ok(self.fail(format!("{name} needs a live busfactory session: start busfactory in a terminal, and busfactory mcp with --session")));
        };
        if name != "tool_list" {
            let limited = self
                .session_limiter
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .take(now);
            if let Err(secs) = limited {
                return Ok(self.fail(format!("rate limit: at most {SESSION_CHANGES_PER_MINUTE} session changes a minute, try again in {secs} s")));
            }
        }
        *session = link.target().ok();
        Ok(match link.call(client, request) {
            Ok(answer) => self.done(answer),
            Err(why) => self.fail(why),
        })
    }

    fn extension_tool(&self, name: &str, args: &Value) -> Result<CallToolResult, ErrorData> {
        let (key, field) = match name {
            "extension_search" => ("query", "query"),
            "extension_install" => ("spec", "spec"),
            _ => ("id", "id"),
        };
        let m = arguments(name, args, &[key], &[])?;
        let given = text(name, m, field)?;
        let result = (|| -> Result<Value, String> {
            let store = Store::open(&self.data.join("extensions"));
            let policy = Policy::load(&self.config.join("extension-policy.toml"))
                .map_err(|e| format!("policy: {e}"))?;
            let registry_dir = std::env::var_os("BUSFACTORY_EXTENSION_REGISTRY")
                .filter(|v| !v.is_empty())
                .map_or_else(|| self.config.join("extension-registry"), PathBuf::from);
            let registry = || Registry::open(&registry_dir).map_err(|e| format!("registry: {e}"));
            let store_err = |e: busfactory_extension::store::StoreError| e.to_string();
            match name {
                "extension_search" => {
                    let rows: Vec<Value> = registry()?
                        .search(given)
                        .into_iter()
                        .filter_map(|e| serde_json::to_value(e).ok())
                        .collect();
                    Ok(json!({ "extensions": rows }))
                }
                "extension_install" => {
                    let (id, version) = match given.split_once('@') {
                        Some((id, v)) => (
                            id,
                            Some(exact(v).ok_or_else(|| format!("{v:?} is not a version x.y.z"))?),
                        ),
                        None => (given, None),
                    };
                    let reg = registry()?;
                    let rec = store
                        .install(&reg, &policy, id, version.as_ref(), &[])
                        .map_err(store_err)?;
                    // Verified before it is enabled, and left off until the keyboard enables it.
                    let pkg =
                        settle_install(&store, id, &reg.revoked, &policy).map_err(store_err)?;
                    Ok(json!({
                        "id": id,
                        "version": rec.active,
                        "hash": pkg.hash,
                        "verified": true,
                        "enabled": false,
                        "enable_with": format!("busfactory extensions enable {id}"),
                    }))
                }
                "extension_update" => {
                    let (id, approved) = given
                        .split_once('@')
                        .map_or((given, None), |(id, version)| (id, Some(version)));
                    let reg = registry()?;
                    if let Some(approved) = approved {
                        let newest = reg.find(id, None).map(|e| e.version.clone());
                        if newest.as_deref() != Some(approved) {
                            return Err(format!(
                                "the registry's newest version of {id} is not the {approved} that was approved, so nothing was updated"
                            ));
                        }
                    }
                    let rec = store.update(&reg, &policy, id, &[]).map_err(store_err)?;
                    let pkg = store.verify(id, &reg.revoked, &policy).map_err(store_err)?;
                    Ok(
                        json!({ "id": id, "version": rec.active, "hash": pkg.hash, "verified": true, "enabled": !rec.disabled }),
                    )
                }
                "extension_verify" => {
                    let pkg = store
                        .verify(given, &registry()?.revoked, &policy)
                        .map_err(store_err)?;
                    Ok(
                        json!({ "id": given, "ok": true, "version": pkg.manifest.version, "hash": pkg.hash }),
                    )
                }
                _ => {
                    store.remove(given).map_err(store_err)?;
                    Ok(json!({ "id": given, "removed": true }))
                }
            }
        })();
        Ok(match result {
            Ok(body) => self.done(body),
            Err(why) => self.fail(clean(&why, 600, false)),
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A store with the template extension installed from a throwaway registry; the id comes back.
    fn installed(home: &std::path::Path) -> (Store, String) {
        let template = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../../examples/extensions/template");
        let registry = home.join("registry");
        let entry = Registry::publish(&registry, &template).unwrap();
        let store = Store::open(&home.join("extensions"));
        let reg = Registry::open(&registry).unwrap();
        store
            .install(&reg, &Policy::default(), &entry.id, None, &[])
            .unwrap();
        (store, entry.id)
    }

    #[test]
    fn j490_an_install_that_does_not_verify_is_removed_not_left_enabled() {
        let home = busfactory_testkit::xdg_temp();
        let (store, id) = installed(home.path());
        // Revoked after the install went in, so the verify that follows it fails.
        let revoked = [Revocation {
            id: id.clone(),
            version: None,
            hash: None,
            reason: "withdrawn".into(),
        }];
        let err = settle_install(&store, &id, &revoked, &Policy::default()).unwrap_err();
        assert!(err.to_string().contains("withdrawn"), "{err}");
        let state = store.state().unwrap();
        assert!(
            state.extensions.get(&id).is_none_or(|r| r.disabled),
            "left installed and enabled: {state:?}"
        );
        assert!(
            !state.extensions.contains_key(&id),
            "an install that fails to verify is removed"
        );
    }

    #[test]
    fn j490_an_install_that_verifies_is_left_disabled() {
        let home = busfactory_testkit::xdg_temp();
        let (store, id) = installed(home.path());
        settle_install(&store, &id, &[], &Policy::default()).unwrap();
        assert!(store.state().unwrap().extensions[&id].disabled);
    }
}
