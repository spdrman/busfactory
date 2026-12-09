//! `account list`. The name, the provider and how the key is held, as a word. No key is read, no
//! keychain is asked and where the key lives is not shown.

use rmcp::model::Tool;
use serde_json::{json, Value};

use super::{tool, Answer};
use crate::read::{failed, take};
use crate::Server;

use busfactory_core::config;

pub(super) fn tools() -> Vec<Tool> {
    vec![tool(
        "account_list",
        "The accounts of the user config: name, provider, label, how the key is held (a word, never the key or where it lives), default model and whether it is enabled.",
        json!({}),
        &[],
        json!({ "accounts": { "type": "array", "items": { "type": "object", "properties": {
            "name": { "type": "string" }, "provider": { "type": "string" }, "label": { "type": "string" },
            "auth": { "type": "string" }, "base_url": { "type": ["string", "null"] },
            "default_model": { "type": ["string", "null"] }, "enabled": { "type": "boolean" }, "rate": {}, "tags": { "type": "array", "items": { "type": "string" } },
            "aliases": { "type": "array", "items": { "type": "string" } },
        } } } }),
        &["accounts"],
    )]
}

pub(super) fn call(server: &Server, name: &str, args: &Value) -> Answer {
    if name != "account_list" {
        return None;
    }
    Some(take(args, name, &[]).map(|_| {
        // Accounts are user-level: the project file is not read.
        let loaded = match config::load(&server.paths.config_file(), None) {
            Ok(l) => l,
            Err(e) => return failed(server, &e.to_string()),
        };
        let rows: Vec<Value> = loaded
            .config
            .accounts
            .iter()
            .map(|a| {
                json!({
                    "name": a.name, "provider": a.provider, "label": a.label.as_deref().unwrap_or(&a.name),
                    "auth": a.auth_kind(), "base_url": a.base_url, "default_model": a.default_model,
                    "enabled": a.enabled, "rate": a.rate, "tags": a.tags, "aliases": a.aliases,
                })
            })
            .collect();
        server.data_result("the list of accounts", json!({ "accounts": rows }))
    }))
}
