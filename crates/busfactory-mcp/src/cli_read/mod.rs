//! J3 (#472): the read-only tools for the rest of the CLI, on the default surface next to
//! `route_list` and `driver_list`. One module per family. Every tool only reads (nothing here
//! writes a file, opens a credential or starts a process), takes a typed input that refuses a field
//! it does not know, answers with `structuredContent` that has gone through the server's
//! redactor, and is listed with `readOnlyHint`.

mod account;
mod config;
mod doctor;
mod driver;
mod logbook;
mod memory;
mod replay;
mod runs;
mod saved;
mod session;
mod skill;
mod timetable;
mod transfer;
mod validate;

use std::io;

use busfactory_core::config::{self as core_config, Config};
use busfactory_core::continuity::Layout;
use busfactory_core::persist::paths::project_dir;
use rmcp::model::{CallToolResult, Tool, ToolAnnotations};
use rmcp::ErrorData;
use serde_json::{json, Map, Value};

use crate::read::{schema, take, text_of};
use crate::{Server, DRAFT_2020_12};

/// What a family answers: `None` when the name is not one of its tools.
pub(super) type Answer = Option<Result<CallToolResult, ErrorData>>;

pub(crate) fn tools() -> Vec<Tool> {
    [
        driver::tools(),
        skill::tools(),
        account::tools(),
        session::tools(),
        transfer::tools(),
        logbook::tools(),
        memory::tools(),
        runs::tools(),
        replay::tools(),
        saved::tools(),
        validate::tools(),
        config::tools(),
        timetable::tools(),
        doctor::tools(),
    ]
    .concat()
}

/// `None` is a name that is not one of these tools.
pub(crate) fn call(server: &Server, name: &str, args: &Value) -> Answer {
    driver::call(server, name, args)
        .or_else(|| skill::call(server, name, args))
        .or_else(|| account::call(server, name, args))
        .or_else(|| session::call(server, name, args))
        .or_else(|| transfer::call(server, name, args))
        .or_else(|| logbook::call(server, name, args))
        .or_else(|| memory::call(server, name, args))
        .or_else(|| runs::call(server, name, args))
        .or_else(|| replay::call(server, name, args))
        .or_else(|| saved::call(server, name, args))
        .or_else(|| validate::call(server, name, args))
        .or_else(|| config::call(server, name, args))
        .or_else(|| timetable::call(server, name, args))
        .or_else(|| doctor::call(server, name, args))
}

/// A read-only tool: `input` and `output` are the `properties` of its two schemas, and neither
/// takes a field it does not name.
pub(super) fn tool(
    name: &'static str,
    about: &'static str,
    input: Value,
    required: &[&str],
    output: Value,
    always: &[&str],
) -> Tool {
    Tool::new(
        name,
        about,
        schema(json!({
            "$schema": DRAFT_2020_12,
            "type": "object",
            "properties": input,
            "required": required,
            "additionalProperties": false,
        })),
    )
    .with_raw_output_schema(schema(json!({
        "$schema": DRAFT_2020_12,
        "type": "object",
        "properties": output,
        "required": always,
        "additionalProperties": false,
    })))
    .with_annotations(
        ToolAnnotations::new()
            .read_only(true)
            .destructive(false)
            .idempotent(true)
            .open_world(false),
    )
}

/// `text` cut at the read cap on a character boundary, and whether it was cut.
pub(super) fn cut_text(text: &str) -> (&str, bool) {
    let mut end = text.len().min(crate::limits::READ_TEXT_MAX_BYTES);
    while !text.is_char_boundary(end) {
        end -= 1;
    }
    (&text[..end], end < text.len())
}

/// The argument `key` of `tool`, which the tool cannot do without.
pub(super) fn needs<'a>(
    map: &'a Map<String, Value>,
    tool: &str,
    key: &str,
) -> Result<&'a str, ErrorData> {
    text_of(map, key)
        .ok_or_else(|| ErrorData::invalid_params(format!("{tool} needs a {key}"), None))
}

/// `take` for a tool that also has whole-number arguments (`numbers`); the others are strings.
pub(super) fn take_n(
    args: &Value,
    tool: &str,
    strings: &[&str],
    numbers: &[&str],
) -> Result<Map<String, Value>, ErrorData> {
    let mut rest = args.clone();
    let mut found = Map::new();
    if let Some(m) = rest.as_object_mut() {
        for k in numbers {
            if let Some(v) = m.remove(*k) {
                if v.as_u64().is_none() {
                    return Err(ErrorData::invalid_params(
                        format!("{tool}: {k} must be a whole number"),
                        None,
                    ));
                }
                found.insert((*k).to_owned(), v);
            }
        }
    }
    let mut map = take(&rest, tool, &[strings, numbers].concat())?;
    map.extend(found);
    Ok(map)
}

/// The merged user and project config, or why it does not load. Never reads a credential.
pub(super) fn load_config(server: &Server) -> Result<core_config::Loaded, String> {
    core_config::load(
        &server.paths.config_file(),
        Some(&project_dir(&server.project).join("settings.toml")),
    )
    .map_err(|e| e.to_string())
}

/// The continuity layout for `topic` (the newest logbook's when it is left out) and the config it
/// came from. A topic is a name, never a path.
pub(super) fn layout(server: &Server, topic: Option<&str>) -> Result<(Layout, Config), String> {
    let loaded = load_config(server)?;
    let layout = Layout::new(&server.project, &loaded.config, &server.paths.data, topic)?;
    Ok((layout, loaded.config))
}

/// An index in memory over the saved sessions, so the file on disk is never opened or changed.
pub(super) fn sessions_index(
    server: &Server,
) -> io::Result<busfactory_core::persist::index::Index> {
    let mut index = busfactory_core::persist::index::Index::in_memory()?;
    let dir = server.paths.state.join("sessions");
    if dir.is_dir() {
        index.rebuild(&dir)?;
    }
    Ok(index)
}
