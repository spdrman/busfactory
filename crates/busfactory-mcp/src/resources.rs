//! `busfactory://` resources (#100): an allow-list of four things and nothing else. The route
//! files and the driver list the read tools already show, and the route schema compiled in.
//! No path, session, config, account or log is reachable from here.

use rmcp::model::{Resource, ResourceTemplate};
use rmcp::ErrorData;
use serde_json::Value;

use crate::Server;

const SCHEMA: &str = include_str!("../schemas/route/v1.json");

/// The static resources, in a fixed order.
pub fn list() -> Vec<Resource> {
    vec![
        Resource::new("busfactory://routes", "routes")
            .with_description("The route_list result: every route of this project and of the user.")
            .with_mime_type("application/json"),
        Resource::new("busfactory://schema/route", "route-schema")
            .with_description("The JSON Schema (v1) of a route file.")
            .with_mime_type("application/schema+json"),
        Resource::new("busfactory://drivers", "drivers")
            .with_description("The driver_list result: the drivers a route stop can name.")
            .with_mime_type("application/json"),
    ]
}

pub fn templates() -> Vec<ResourceTemplate> {
    vec![
        ResourceTemplate::new("busfactory://routes/{scope}/{name}", "route-file")
            .with_description("One route file as TOML. The scope is `project` or `user`.")
            .with_mime_type("application/toml"),
    ]
}

/// The execution resources, listed only with `--allow run` (#105).
pub fn run_templates() -> Vec<ResourceTemplate> {
    vec![
        ResourceTemplate::new("busfactory://executions/{execution}", "execution-status")
            .with_description("The execution_status body of an execution this server started, without the tail.")
            .with_mime_type("application/json"),
        ResourceTemplate::new("busfactory://executions/{execution}/log", "execution-log")
            .with_description("The redacted output of an execution this server started, wrapped as data and cut at the result cap.")
            .with_mime_type("text/plain"),
    ]
}

impl Server {
    /// The mime type and text of `uri`. Anything outside the allow-list, a name that is not a
    /// plain route name, and a route that does not exist are all `-32602`.
    pub fn read_resource_text(&self, uri: &str) -> Result<(&'static str, String), ErrorData> {
        let unknown = || ErrorData::invalid_params("unknown resource", None);
        let path = uri.strip_prefix("busfactory://").ok_or_else(unknown)?;
        let json = |mut v: Value| {
            self.redactor.redact_json(&mut v);
            Ok(("application/json", v.to_string()))
        };
        match path.split('/').collect::<Vec<_>>().as_slice() {
            ["routes"] => json(self.list_routes()),
            ["drivers"] => json(serde_json::json!({ "drivers": self.driver_rows() })),
            ["schema", "route"] => Ok(("application/schema+json", SCHEMA.to_owned())),
            ["routes", scope, name] => match self.route_file(name, Some(scope))? {
                Some((_, _, text)) => {
                    Ok(("application/toml", self.redactor.redact(&text).into_owned()))
                }
                None => Err(unknown()),
            },
            // Handles this process gave out and nothing else: an id from disk or from another
            // process is not in the table, so it is as unknown as any other string.
            ["executions", execution, rest @ ..]
                if self.caps().run && matches!(rest, [] | ["log"]) =>
            {
                let runs = self.runs.as_ref().ok_or_else(unknown)?;
                if !rest.is_empty() {
                    let max = busfactory_core::config::Limits::default().result_max_bytes;
                    let text = runs
                        .log_text(execution, &self.redactor, max)
                        .ok_or_else(unknown)?;
                    Ok(("text/plain", text))
                } else {
                    let mut body = runs.body(execution, &self.redactor).ok_or_else(unknown)?;
                    body.as_object_mut().map(|o| o.remove("tail"));
                    json(body)
                }
            }
            _ => Err(unknown()),
        }
    }
}
