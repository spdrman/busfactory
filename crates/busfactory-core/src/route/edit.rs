//! The designer's half of the format (#309): a route file read as a `Draft`, a draft written back
//! into the file it came from with `toml_edit`, so comments and layout survive, and the optional
//! `[ui]` table of node positions that the compiler and `plan_hash` never see.

use std::borrow::Cow;
use std::collections::BTreeMap;
use std::path::Path;

use serde::{Deserialize, Serialize};
use toml_edit::{Array, ArrayOfTables, DocumentMut, Item, Table, Value};
use ts_rs::TS;

use super::compile::content_hash;
use super::{
    stop_keys, valid_name, validate, Capability, File, Mode, Output, RouteError, RouteLimits,
    Runtime, SaveError, StopIsolation, MAX_BYTES,
};
use crate::ids::DriverName;
use crate::persist::fs::{create_private_dir, read_regular, write_atomic, ReadError};

/// A route as the designer edits it. The name is not here: it is the file's name.
#[derive(Serialize, Deserialize, TS, Clone, PartialEq, Eq, Debug, Default)]
pub struct Draft {
    pub description: String,
    pub revision: Option<String>,
    pub stops: Vec<DraftStop>,
    pub connections: Vec<DraftConnection>,
    pub limits: Option<RouteLimits>,
    pub approvals: Vec<Capability>,
}

#[derive(Serialize, Deserialize, TS, Clone, PartialEq, Eq, Debug, Default)]
pub struct DraftStop {
    /// Which `[[stop]]` of the file this one is, so its comments move with it; `None` for a new one.
    pub origin: Option<u32>,
    pub id: Option<String>,
    pub driver: String,
    pub prompt: String,
    /// `None` is the driver's own model.
    pub model: Option<String>,
    pub gate: Option<String>,
    /// `on_fail = "retry:N"`; 0 is none.
    pub retries: u32,
    pub runtime: Runtime,
    pub mode: Mode,
    pub parent: Option<String>,
    pub requires: Vec<Capability>,
    pub isolation: StopIsolation,
    /// Which attached sessions the stop may use (a glob over names, or `model:<name>`).
    pub attach_to: Option<String>,
    pub output: Output,
    /// Where the node was put by hand; `None` leaves it to the layout.
    pub position: Option<Position>,
}

#[derive(Serialize, Deserialize, TS, Clone, PartialEq, Eq, Debug, Default)]
pub struct DraftConnection {
    pub origin: Option<u32>,
    pub from: String,
    pub to: String,
    /// Empty is "when `from` completed".
    pub when: String,
    pub max_iterations: Option<u32>,
}

#[derive(Serialize, Deserialize, TS, Clone, Copy, PartialEq, Eq, Debug, Default)]
pub struct Position {
    pub x: i32,
    pub y: i32,
}

/// Reads `text` into a draft. It only has to have the shape of a route: a draft that does not
/// validate still opens, so it can be fixed.
pub fn open(text: &str) -> Result<Draft, RouteError> {
    let toml = |e: &dyn std::fmt::Display| RouteError::Toml(e.to_string());
    let file: File = toml::from_str(text).map_err(|e| toml(&e))?;
    let doc: DocumentMut = text.parse().map_err(|e: toml_edit::TomlError| toml(&e))?;
    let keys = stop_keys(
        file.stops
            .iter()
            .map(|s| (s.driver.as_str(), s.id.as_deref())),
    );
    let ui = doc.get("ui").and_then(Item::as_table_like);
    let stops = file
        .stops
        .into_iter()
        .zip(keys)
        .zip(0u32..)
        .map(|((s, key), origin)| {
            let at = ui.and_then(|ui| ui.get(&key)).and_then(Item::as_table_like);
            let coordinate = |k: &str| {
                let n = at?.get(k)?.as_integer()?;
                i32::try_from(n).ok()
            };
            DraftStop {
                origin: Some(origin),
                id: s.id,
                driver: s.driver,
                prompt: s.prompt,
                model: s.model,
                gate: s.gate,
                // Anything but `retry:N` is the validator's to complain about.
                retries: s
                    .on_fail
                    .as_deref()
                    .and_then(|v| v.strip_prefix("retry:")?.trim().parse().ok())
                    .unwrap_or(0),
                runtime: s.runtime,
                mode: s.mode,
                parent: s.parent,
                requires: s.requires,
                isolation: s.isolation,
                attach_to: s.attach_to,
                output: s.output,
                position: coordinate("x")
                    .zip(coordinate("y"))
                    .map(|(x, y)| Position { x, y }),
            }
        })
        .collect();
    Ok(Draft {
        description: file.description,
        revision: file.revision,
        stops,
        connections: file
            .connections
            .into_iter()
            .zip(0u32..)
            .map(|(r, origin)| DraftConnection {
                origin: Some(origin),
                from: r.from,
                to: r.to,
                when: r.when.unwrap_or_default(),
                max_iterations: r.max_iterations,
            })
            .collect(),
        limits: file.limits,
        approvals: file.approvals.map(|a| a.required_for).unwrap_or_default(),
    })
}

/// Whether two values say the same thing, however they are written.
fn same(a: &Value, b: &Value) -> bool {
    match (a, b) {
        (Value::String(a), Value::String(b)) => a.value() == b.value(),
        (Value::Integer(a), Value::Integer(b)) => a.value() == b.value(),
        (Value::Array(a), Value::Array(b)) => {
            a.len() == b.len() && a.iter().zip(b.iter()).all(|(a, b)| same(a, b))
        }
        _ => false,
    }
}

/// Puts `key = new` into `table`. A value that already says the same is not touched, and a changed
/// one keeps the old one's decoration (its trailing comment). `None` removes the key. `default`
/// is what leaving the key out means, so it is never added.
fn set(table: &mut Table, key: &str, new: Option<Value>, default: Option<Value>) {
    let Some(mut new) = new else {
        table.remove(key);
        return;
    };
    match table.get_mut(key).and_then(Item::as_value_mut) {
        Some(old) => {
            if !same(old, &new) {
                *new.decor_mut() = old.decor().clone();
                *old = new;
            }
        }
        None => {
            if !default.is_some_and(|d| same(&d, &new)) {
                table.insert(key, Item::Value(new));
            }
        }
    }
}

fn words<'a>(of: impl Iterator<Item = &'a str>) -> Value {
    Value::Array(of.collect::<Array>())
}

/// The wire name of one of the format's enums.
fn word(v: impl Serialize) -> Value {
    match serde_json::to_value(v) {
        Ok(serde_json::Value::String(s)) => s.into(),
        _ => "".into(),
    }
}

fn text(v: Option<&str>) -> Option<Value> {
    v.filter(|v| !v.is_empty()).map(Value::from)
}

fn number(v: Option<u32>) -> Option<Value> {
    v.map(|v| Value::from(i64::from(v)))
}

/// Rewrites the array of tables `name` so it holds one table per item, each starting from the
/// table the item came from. The tables keep the places in the file the old ones had.
fn tables<T>(
    doc: &mut DocumentMut,
    name: &str,
    items: &[T],
    origin: impl Fn(&T) -> Option<u32>,
    fill: impl Fn(&mut Table, &T),
) {
    let mut old: Vec<Option<Table>> = doc
        .remove(name)
        .and_then(|i| i.into_array_of_tables().ok())
        .map(|a| a.into_iter().map(Some).collect())
        .unwrap_or_default();
    let mut places: Vec<usize> = old.iter().flatten().filter_map(Table::position).collect();
    places.sort_unstable();
    let mut out = ArrayOfTables::new();
    for (i, item) in items.iter().enumerate() {
        let mut table = origin(item)
            .and_then(|o| old.get_mut(o as usize)?.take())
            .unwrap_or_default();
        if let Some(at) = places.get(i).or(places.last()) {
            table.set_position(*at);
        }
        fill(&mut table, item);
        out.push(table);
    }
    if !out.is_empty() {
        doc.insert(name, Item::ArrayOfTables(out));
    }
}

/// The table `name`, made (or turned from an inline one) when it has to be.
fn table<'a>(doc: &'a mut DocumentMut, name: &str) -> Option<&'a mut Table> {
    let had = doc
        .remove(name)
        .and_then(|i| i.into_table().ok())
        .unwrap_or_default();
    doc.insert(name, Item::Table(had));
    doc.get_mut(name)?.as_table_mut()
}

/// `base` (the file the draft was opened from, or "" for a new one) saying what `draft` says, under
/// `name`. Only what changed is rewritten.
pub fn apply(base: &str, name: &str, draft: &Draft) -> Result<String, RouteError> {
    let mut doc: DocumentMut = base
        .parse()
        .map_err(|e: toml_edit::TomlError| RouteError::Toml(e.to_string()))?;
    let root = doc.as_table_mut();
    if base.trim().is_empty() || root.contains_key("name") {
        set(root, "name", Some(name.into()), None);
    }
    set(
        root,
        "description",
        Some(draft.description.as_str().into()),
        Some("".into()),
    );
    set(root, "revision", text(draft.revision.as_deref()), None);
    tables(
        &mut doc,
        "stop",
        &draft.stops,
        |s| s.origin,
        |t, s| {
            set(t, "id", text(s.id.as_deref()), None);
            set(t, "driver", Some(s.driver.as_str().into()), None);
            set(t, "prompt", Some(s.prompt.as_str().into()), None);
            set(t, "model", text(s.model.as_deref()), None);
            set(t, "gate", text(s.gate.as_deref()), None);
            let retry = (s.retries > 0).then(|| Value::from(format!("retry:{}", s.retries)));
            set(t, "on_fail", retry, None);
            set(
                t,
                "runtime",
                Some(word(s.runtime)),
                Some(word(Runtime::default())),
            );
            set(t, "mode", Some(word(s.mode)), Some(word(Mode::default())));
            set(t, "parent", text(s.parent.as_deref()), None);
            let requires = words(s.requires.iter().map(|c| c.as_str()));
            set(
                t,
                "requires",
                Some(requires),
                Some(Value::Array(Array::new())),
            );
            set(
                t,
                "isolation",
                Some(word(s.isolation)),
                Some(word(StopIsolation::default())),
            );
            set(t, "attach_to", text(s.attach_to.as_deref()), None);
            set(
                t,
                "output",
                Some(word(s.output)),
                Some(word(Output::default())),
            );
        },
    );
    tables(
        &mut doc,
        "connection",
        &draft.connections,
        |r| r.origin,
        |t, r| {
            set(t, "from", Some(r.from.as_str().into()), None);
            set(t, "to", Some(r.to.as_str().into()), None);
            set(t, "when", text(Some(r.when.as_str())), None);
            set(t, "max_iterations", number(r.max_iterations), None);
        },
    );
    match draft.limits {
        None => {
            doc.remove("limits");
        }
        Some(l) => {
            if let Some(t) = table(&mut doc, "limits") {
                set(t, "max_driver_shifts", number(l.max_driver_shifts), None);
                set(t, "max_parallel", number(l.max_parallel), None);
                set(t, "max_wall_seconds", number(l.max_wall_seconds), None);
            }
        }
    }
    if draft.approvals.is_empty() {
        doc.remove("approvals");
    } else if let Some(t) = table(&mut doc, "approvals") {
        let held = words(draft.approvals.iter().map(|c| c.as_str()));
        set(t, "required_for", Some(held), None);
    }

    // Positions, under the keys the stops have now.
    let keys = stop_keys(draft.stops.iter().map(|s| {
        (
            s.driver.as_str(),
            s.id.as_deref().filter(|id| !id.is_empty()),
        )
    }));
    let placed: BTreeMap<&str, Position> = keys
        .iter()
        .zip(&draft.stops)
        .filter_map(|(k, s)| Some((k.as_str(), s.position?)))
        .collect();
    let mut ui = doc
        .remove("ui")
        .and_then(|i| i.into_table().ok())
        .unwrap_or_default();
    let stale: Vec<String> = ui
        .iter()
        .map(|(k, _)| k.to_owned())
        .filter(|k| !placed.contains_key(k.as_str()))
        .collect();
    for k in stale {
        ui.remove(&k);
    }
    for (key, at) in placed {
        let mut entry = match ui.remove(key).and_then(|i| i.into_table().ok()) {
            Some(had) => had,
            None => {
                let mut new = Table::new();
                // Past every table of the file, so positions sit at its end.
                new.set_position(usize::MAX / 2);
                new
            }
        };
        set(&mut entry, "x", Some(i64::from(at.x).into()), None);
        set(&mut entry, "y", Some(i64::from(at.y).into()), None);
        ui.insert(key, Item::Table(entry));
    }
    if !ui.is_empty() {
        ui.set_implicit(true);
        doc.insert("ui", Item::Table(ui));
    }
    Ok(doc.to_string())
}

/// `source` without its `[ui]` table: what the compiler hashes, so moving a node changes no plan.
/// A file with none (or one that does not parse) is returned as it is.
pub fn without_ui(source: &str) -> Cow<'_, str> {
    match source.parse::<DocumentMut>() {
        Ok(mut doc) if doc.contains_key("ui") => {
            doc.remove("ui");
            Cow::Owned(doc.to_string())
        }
        _ => Cow::Borrowed(source),
    }
}

/// Writes `text`, byte for byte what the person saw in the diff, as route `name`. `expected` is
/// the revision (`content_hash`) of the file the draft was opened from, or `None` for a new file,
/// so a file changed in the meantime is never overwritten. Returns the new revision.
pub fn write(
    dir: &Path,
    name: &str,
    text: &str,
    expected: Option<&str>,
    roster: &[DriverName],
) -> Result<String, SaveError> {
    if !valid_name(name) {
        return Err(SaveError::Name(name.to_owned()));
    }
    let found = validate(text, name, roster);
    if !found.ok {
        return Err(SaveError::Invalid(found.errors));
    }
    if text.len() > MAX_BYTES {
        return Err(SaveError::Io(format!(
            "the route is {} bytes, the most is {MAX_BYTES}",
            text.len()
        )));
    }
    let path = dir.join(format!("{name}.toml"));
    match (current(&path)?, expected) {
        (None, None) => {}
        (Some(now), Some(then)) if content_hash(&now) == then => {}
        (Some(_), None) => return Err(SaveError::Exists(path)),
        _ => return Err(SaveError::Changed(name.to_owned())),
    }
    let io = |at: &Path, e: std::io::Error| SaveError::Io(format!("{}: {e}", at.display()));
    create_private_dir(dir).map_err(|e| SaveError::Io(e.to_string()))?;
    write_atomic(&path, text).map_err(|e| io(&path, e))?;
    Ok(content_hash(text))
}

/// The text of the route file at `path`, `None` when there is none. A link or anything but a
/// plain file is refused.
pub fn current(path: &Path) -> Result<Option<String>, SaveError> {
    let bad = |why: String| SaveError::Io(format!("{}: {why}", path.display()));
    match std::fs::symlink_metadata(path) {
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(e) => Err(bad(e.to_string())),
        Ok(md) if !md.is_file() => Err(bad("not a plain file".into())),
        Ok(_) => {
            let bytes =
                read_regular(path, 1024 * 1024).map_err(|e: ReadError| bad(e.to_string()))?;
            String::from_utf8(bytes)
                .map(Some)
                .map_err(|_| bad("not UTF-8 text".into()))
        }
    }
}
