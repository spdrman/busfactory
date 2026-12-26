use std::path::Path;

use serde_json::Value as Json;
use toml_edit::{Array, DocumentMut, Item, Table, Value};

use super::{parse_file, Config};

pub const EDITABLE: [&str; 3] = ["ui", "persist", "memory"];

fn to_value(key: &str, json: &Json) -> Result<Value, String> {
    match json {
        Json::Bool(b) => Ok(Value::from(*b)),
        Json::String(s) => Ok(Value::from(s.as_str())),
        Json::Number(n) => n
            .as_i64()
            .map(Value::from)
            .or_else(|| n.as_f64().map(Value::from))
            .ok_or_else(|| format!("{key}: that number does not fit")),
        Json::Array(items) => {
            let mut array = Array::new();
            for item in items {
                let text = item
                    .as_str()
                    .ok_or_else(|| format!("{key}: a list holds text only"))?;
                array.push(text);
            }
            Ok(Value::from(array))
        }
        _ => Err(format!(
            "{key}: the value is a flag, a number, text or a list of text"
        )),
    }
}

pub fn set(text: &str, key: &str, value: &Json) -> Result<String, String> {
    let valid = |s: &str| {
        !s.is_empty()
            && s.chars()
                .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '_')
    };
    let (table, field) = key
        .split_once('.')
        .filter(|(t, f)| valid(t) && valid(f))
        .ok_or_else(|| {
            format!("{key}: a setting is <table>.<name>, such as persist.log_files_kept")
        })?;
    if !EDITABLE.contains(&table) {
        return Err(format!(
            "{key}: only the tables {} can be edited from here; permissions, MCP capabilities, tools, hooks, accounts, providers, limits and paths stay with the person",
            EDITABLE.join(", ")
        ));
    }
    let known = serde_json::to_value(Config::default())
        .ok()
        .and_then(|c| c.get(table)?.get(field).cloned());
    if known.is_none() {
        return Err(format!("{key} is not a setting"));
    }
    let before: Config =
        toml::from_str(text).map_err(|e| format!("the config does not load: {e}"))?;
    let mut doc: DocumentMut = text
        .parse()
        .map_err(|e| format!("the config does not parse: {e}"))?;
    let mut new = to_value(key, value)?;
    let section = doc
        .entry(table)
        .or_insert(Item::Table(Table::new()))
        .as_table_mut()
        .ok_or_else(|| format!("{table} is not a table in the config"))?;
    if let Some(Item::Value(old)) = section.get(field) {
        *new.decor_mut() = old.decor().clone();
    }
    section.insert(field, Item::Value(new));
    let after_text = doc.to_string();
    let after: Config = toml::from_str(&after_text).map_err(|e| format!("{key}: {e}"))?;
    parse_file(Path::new("config.toml"), &after_text).map_err(|e| e.to_string())?;
    let outside = |c: &Config| {
        let mut v = serde_json::to_value(c).unwrap_or_default();
        if let Some(o) = v.as_object_mut() {
            o.remove(table);
        }
        v
    };
    if outside(&before) != outside(&after) {
        return Err(format!(
            "{key}: that would change something outside {table}, so nothing was written"
        ));
    }
    Ok(after_text)
}
