use std::path::{Path, PathBuf};

use busfactory_core::attach::clean;
use busfactory_extension::package::Package;
use busfactory_extension::policy::Policy;
use busfactory_extension::registry::Registry;
use busfactory_extension::sandbox::OFFICIAL_CLIS;
use busfactory_extension::store::{Store, StoreError};
use busfactory_extension::version::exact;
use rmcp::model::{CallToolResult, Tool, ToolAnnotations};
use rmcp::ErrorData;
use serde_json::{json, Value};

use crate::{arguments, schema, text, Server, DRAFT_2020_12};

const TOOLS: [(&str, bool, &str); 7] = [
    ("extension_list", false, "The installed extensions as busfactory extensions list --json prints them: the version in use, the versions kept, whether each is pinned or disabled, and what was quarantined."),
    ("extension_enable", true, "Enable an installed extension, so the host may run its program. It re-checks the package against its recorded hash, the registry's revocations and the policy, and it needs the digest you were shown (extension_list, extension_verify), so it never enables a package you did not see. The person is asked first, with the source, the digest and what the package lets the host run."),
    ("extension_disable", true, "Keep an installed extension from being used."),
    ("extension_pin", true, "Refuse updates of an installed extension until it is unpinned."),
    ("extension_unpin", true, "Let an installed extension be updated again."),
    ("extension_rollback", true, "Make the previous installed version of an extension active again, after it is re-hashed and checked. The person is asked first."),
    ("extension_publish", true, "Add a package directory to the registry directory, with its content hash. It does not install or enable anything."),
];

pub(crate) fn is_ours(name: &str) -> bool {
    TOOLS.iter().any(|(n, ..)| *n == name)
}

pub(crate) fn tools() -> Vec<Tool> {
    let string = json!({ "type": "string" });
    let boolean = json!({ "type": "boolean" });
    TOOLS
        .iter()
        .map(|(name, change, about)| {
            let (props, required): (Value, Vec<&str>) = match *name {
                "extension_list" => (json!({}), vec![]),
                "extension_enable" => (json!({ "id": string, "digest": string }), vec!["id", "digest"]),
                "extension_publish" => (json!({ "dir": string }), vec!["dir"]),
                _ => (json!({ "id": string }), vec!["id"]),
            };
            let out: Value = match *name {
                "extension_list" => json!({ "extensions": { "type": "object" }, "revoked": { "type": "array", "items": { "type": "object" } } }),
                "extension_enable" => json!({ "id": string, "enabled": boolean, "version": string, "hash": string }),
                "extension_disable" => json!({ "id": string, "disabled": boolean }),
                "extension_pin" | "extension_unpin" => json!({ "id": string, "pinned": boolean }),
                "extension_rollback" => json!({ "id": string, "version": { "type": ["string", "null"] }, "hash": string, "enabled": boolean }),
                _ => json!({ "id": string, "version": string, "hash": string }),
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
                ToolAnnotations::new().read_only(!change).destructive(false).idempotent(*name != "extension_rollback").open_world(false),
            )
        })
        .collect()
}

pub(crate) fn target(tool: &str, args: &Value) -> Option<String> {
    let key = match tool {
        "extension_install" => "spec",
        "extension_update" | "extension_enable" | "extension_rollback" | "extension_remove" => "id",
        _ => return None,
    };
    let given = args.get(key)?.as_str()?;
    let id = given.split_once('@').map_or(given, |(id, _)| id);
    (!id.is_empty()).then(|| id.to_owned())
}

fn permissions(pkg: &Package, policy: &Policy) -> String {
    let programs: Vec<String> = pkg
        .manifest
        .cli
        .executable_candidates
        .iter()
        .map(|p| {
            let on = OFFICIAL_CLIS.contains(&p.as_str()) || policy.extra_official_clis.contains(p);
            let verdict = if on {
                "on the host's allowlist"
            } else {
                "not on the host's allowlist, so it will not run"
            };
            format!("program {} ({verdict})", clean(p, 64, false))
        })
        .collect();
    format!(
        "It lets the host run: {}; argv: {}.",
        programs.join(", "),
        clean(&pkg.manifest.execution.argv.join(" "), 300, false)
    )
}

impl Server {
    fn extension_home(&self) -> Result<(Store, Policy, PathBuf), String> {
        let store = Store::open(&self.data.join("extensions"));
        let policy = Policy::load(&self.config.join("extension-policy.toml"))
            .map_err(|e| format!("policy: {e}"))?;
        let registry = std::env::var_os("BUSFACTORY_EXTENSION_REGISTRY")
            .filter(|v| !v.is_empty())
            .map_or_else(|| self.config.join("extension-registry"), PathBuf::from);
        Ok((store, policy, registry))
    }

    pub(crate) fn extension_evidence(&self, tool: &str, args: &Value) -> Option<String> {
        self.extension_detail(tool, args).ok()
    }

    pub(crate) fn extension_confirmation(
        &self,
        tool: &str,
        args: &Value,
        evidence: Option<&str>,
    ) -> String {
        let id = target(tool, args).unwrap_or_default();
        let id = clean(&id, 200, false);
        let what = match tool {
            "extension_install" => "install",
            "extension_update" => "update",
            "extension_enable" => "enable, so the host may run its program,",
            "extension_rollback" => "roll back",
            _ => "remove, with its files,",
        };
        let detail = match evidence {
            Some(shown) => shown.to_owned(),
            None => self
                .extension_detail(tool, args)
                .unwrap_or_else(|why| format!("It cannot be shown: {}.", clean(&why, 300, false))),
        };
        format!("Confirm: {what} the extension {id}. {detail}")
    }

    fn extension_detail(&self, tool: &str, args: &Value) -> Result<String, String> {
        let (store, policy, registry_dir) = self.extension_home()?;
        let id = target(tool, args).ok_or("no extension named")?;
        let source = clean(&registry_dir.display().to_string(), 200, false);
        let installed = || -> Result<(String, String), String> {
            let rec = store
                .state()
                .map_err(|e| e.to_string())?
                .extensions
                .get(&id)
                .cloned()
                .ok_or_else(|| format!("{id} is not installed"))?;
            let version = rec.active.ok_or("it has no active version")?;
            let digest = rec.versions.get(&version).cloned().unwrap_or_default();
            Ok((version, digest))
        };
        match tool {
            "extension_install" | "extension_update" => {
                let registry =
                    Registry::open(&registry_dir).map_err(|e| format!("registry: {e}"))?;
                let version = match args
                    .get("spec")
                    .and_then(Value::as_str)
                    .and_then(|s| s.split_once('@'))
                {
                    Some((_, v)) => {
                        Some(exact(v).ok_or_else(|| format!("{v:?} is not a version x.y.z"))?)
                    }
                    None => None,
                };
                let entry = registry
                    .find(&id, version.as_ref())
                    .ok_or_else(|| format!("{id} is not in the registry"))?;
                let pkg = registry.fetch(entry, &policy).map_err(|e| e.to_string())?;
                Ok(format!(
                    "Source: registry {source}, version {}, digest {}. {}",
                    clean(&entry.version, 40, false),
                    pkg.hash,
                    permissions(&pkg, &policy)
                ))
            }
            "extension_enable" => {
                let revoked = store.state().map_err(|e| e.to_string())?.revoked;
                let pkg = store
                    .verify(&id, &revoked, &policy)
                    .map_err(|e: StoreError| e.to_string())?;
                Ok(format!(
                    "Source: registry {source}, installed version {}, digest {}. {}",
                    clean(&pkg.manifest.version, 40, false),
                    pkg.hash,
                    permissions(&pkg, &policy)
                ))
            }
            "extension_rollback" => {
                let rec = store
                    .state()
                    .map_err(|e| e.to_string())?
                    .extensions
                    .get(&id)
                    .cloned()
                    .ok_or_else(|| format!("{id} is not installed"))?;
                let previous = rec.previous.ok_or("there is no earlier version")?;
                let digest = rec.versions.get(&previous).cloned().unwrap_or_default();
                Ok(format!("Source: the copy kept from registry {source}, version {}, digest {digest}. It is re-hashed and checked first.", clean(&previous, 40, false)))
            }
            _ => {
                let (version, digest) = installed()?;
                Ok(format!(
                    "Source: registry {source}, installed version {}, digest {digest}.",
                    clean(&version, 40, false)
                ))
            }
        }
    }

    pub(crate) fn extension_admin_tool(
        &self,
        name: &str,
        args: &Value,
    ) -> Result<CallToolResult, ErrorData> {
        let m = match name {
            "extension_list" => arguments(name, args, &[], &[])?,
            "extension_enable" => arguments(name, args, &["id", "digest"], &[])?,
            "extension_publish" => arguments(name, args, &["dir"], &[])?,
            _ => arguments(name, args, &["id"], &[])?,
        };
        let field = |k: &str| {
            if m.contains_key(k) {
                text(name, m, k)
            } else {
                Ok("")
            }
        };
        let (id, digest, dir) = (field("id")?, field("digest")?, field("dir")?);
        let result = (|| -> Result<Value, String> {
            let (store, policy, registry_dir) = self.extension_home()?;
            let store_err = |e: StoreError| e.to_string();
            match name {
                "extension_list" => serde_json::to_value(store.state().map_err(store_err)?)
                    .map_err(|e| e.to_string()),
                "extension_enable" => {
                    let revoked = Registry::open(&registry_dir)
                        .map_err(|e| {
                            format!(
                                "registry: {e}; enable could not check the registry's revocations"
                            )
                        })?
                        .revoked;
                    let pkg = store.verify(id, &revoked, &policy).map_err(store_err)?;
                    if pkg.hash != digest {
                        return Err(format!(
                            "the digest {digest} is not the one of {id}, which has {}. {} Nothing was enabled.",
                            pkg.hash,
                            permissions(&pkg, &policy)
                        ));
                    }
                    store.set_disabled(id, false).map_err(store_err)?;
                    Ok(
                        json!({ "id": id, "enabled": true, "version": pkg.manifest.version, "hash": pkg.hash }),
                    )
                }
                "extension_disable" => {
                    store.set_disabled(id, true).map_err(store_err)?;
                    Ok(json!({ "id": id, "disabled": true }))
                }
                "extension_pin" | "extension_unpin" => {
                    let pinned = name == "extension_pin";
                    store.set_pinned(id, pinned).map_err(store_err)?;
                    Ok(json!({ "id": id, "pinned": pinned }))
                }
                "extension_rollback" => {
                    let rec = store.rollback(id, &policy).map_err(store_err)?;
                    let hash = rec
                        .active
                        .as_ref()
                        .and_then(|v| rec.versions.get(v))
                        .cloned()
                        .unwrap_or_default();
                    Ok(
                        json!({ "id": id, "version": rec.active, "hash": hash, "enabled": !rec.disabled }),
                    )
                }
                _ => {
                    let entry = Registry::publish(&registry_dir, Path::new(dir))
                        .map_err(|e| e.to_string())?;
                    Ok(json!({ "id": entry.id, "version": entry.version, "hash": entry.hash }))
                }
            }
        })();
        Ok(match result {
            Ok(body) => self.done(body),
            Err(why) => self.fail(clean(&why, 600, false)),
        })
    }
}
