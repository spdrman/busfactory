//! Tools added to a running session (#477): a CLI allow pattern such as `bash(tea *)`, granted to
//! named drivers or all of them, for this session or saved to the config. The registry is read when
//! a shift starts, so the next shift sees a change with no restart.
//!
//! One registry per process (`LiveTools::session`) is shared by the `/tool` slash command, the
//! control socket's `tool` request (what the MCP tools send) and the shift loop. A tool a client
//! added is not approved: every call that only it covers asks, in every mode but the ones that
//! refuse a prompt, until the keyboard allows it.

use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, MutexGuard, OnceLock};

use serde_json::{json, Value};

use crate::driver::ToolPattern;
use crate::route::Capability;
use crate::tools::spec_matches;

/// Programs that run whatever they are handed, so a pattern on them is a pattern on everything.
const RUNNERS: [&str; 12] = [
    "sh", "bash", "zsh", "dash", "fish", "ksh", "sudo", "su", "doas", "env", "eval", "exec",
];

#[derive(Clone, PartialEq, Eq, Debug)]
pub struct LiveTool {
    pub pattern: ToolPattern,
    pub description: String,
    /// Empty means every driver.
    pub drivers: Vec<String>,
    /// Capabilities a route stop may `require` that this tool grants, besides what `bash` grants.
    pub grants: Vec<Capability>,
    pub saved: bool,
    /// The MCP client that added it; `None` for the keyboard.
    pub via: Option<String>,
    /// Added at the keyboard, or allowed there since. Until then every call asks.
    pub approved: bool,
}

impl LiveTool {
    fn row(&self) -> Value {
        json!({
            "pattern": self.pattern.to_string(),
            "description": self.description,
            "drivers": self.drivers,
            "grants": self.grants.iter().map(|c| c.as_str()).collect::<Vec<_>>(),
            "saved": self.saved,
            "via": self.via,
            "approved": self.approved,
        })
    }
}

#[derive(Default)]
struct Inner {
    tools: Vec<LiveTool>,
    file: Option<PathBuf>,
}

#[derive(Default)]
pub struct LiveTools {
    inner: Mutex<Inner>,
}

/// `tea` is `bash(tea *)`; anything with a `(` is read as a pattern. A tool is one program: the
/// first word is a plain name or path, never a glob or a program that runs its arguments.
fn pattern_of(text: &str) -> Result<ToolPattern, String> {
    let text = text.trim();
    let wrapped;
    let text = if text.contains('(') {
        text
    } else {
        wrapped = format!("bash({text} *)");
        &wrapped
    };
    let p: ToolPattern = text
        .parse()
        .map_err(|()| format!("{text:?} is not a pattern such as bash(tea *)"))?;
    let spec = p.spec.as_deref().unwrap_or("");
    let first = spec.split_whitespace().next().unwrap_or("");
    if p.tool != "bash" || first.is_empty() {
        return Err(format!(
            "{p} is not a bash(...) pattern: a tool is a command line program, such as bash(tea *)"
        ));
    }
    if spec.contains([';', '&', '|', '<', '>', '$', '`', '(', ')', '\n']) {
        return Err(format!(
            "{p} names more than one command: a tool is one program"
        ));
    }
    if !first
        .chars()
        .all(|c| c.is_ascii_alphanumeric() || "._+-/".contains(c))
    {
        return Err(format!(
            "{p}: the program name {first:?} must be a plain name, not a glob"
        ));
    }
    if RUNNERS.contains(&first.rsplit('/').next().unwrap_or(first)) {
        return Err(format!(
            "{p}: {first} shifts whatever it is given, so a pattern on it allows everything"
        ));
    }
    Ok(p)
}

/// The words of `line`, with single and double quotes kept together.
fn words(line: &str) -> Result<Vec<String>, String> {
    let (mut out, mut cur, mut quote, mut any) = (Vec::new(), String::new(), None, false);
    for c in line.chars() {
        match (quote, c) {
            (Some(q), c) if c == q => quote = None,
            (Some(_), c) => cur.push(c),
            (None, '"' | '\'') => {
                quote = Some(c);
                any = true;
            }
            (None, c) if c.is_whitespace() => {
                if any || !cur.is_empty() {
                    out.push(std::mem::take(&mut cur));
                    any = false;
                }
            }
            (None, c) => cur.push(c),
        }
    }
    if quote.is_some() {
        return Err("a quote is not closed".into());
    }
    if any || !cur.is_empty() {
        out.push(cur);
    }
    Ok(out)
}

fn strings(v: Option<&Value>) -> Vec<String> {
    v.and_then(Value::as_array)
        .map(|a| {
            a.iter()
                .filter_map(Value::as_str)
                .map(str::to_owned)
                .collect()
        })
        .unwrap_or_default()
}

impl LiveTools {
    /// The registry of this process, which the slash command, the control socket and the shift loop share.
    pub fn session() -> &'static Arc<LiveTools> {
        static SESSION: OnceLock<Arc<LiveTools>> = OnceLock::new();
        SESSION.get_or_init(Arc::default)
    }

    fn lock(&self) -> MutexGuard<'_, Inner> {
        self.inner
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    /// Reads the saved tools from `file` (none is fine) and saves to it from now on.
    pub fn bind(&self, file: &Path) -> Result<(), String> {
        let mut saved = Vec::new();
        match std::fs::read_to_string(file) {
            Ok(text) => {
                let doc: toml::Table = text
                    .parse()
                    .map_err(|e| format!("{}: {e}", file.display()))?;
                for t in doc
                    .get("tool")
                    .and_then(toml::Value::as_array)
                    .into_iter()
                    .flatten()
                {
                    let get = |k: &str| t.get(k).and_then(toml::Value::as_str).map(str::to_owned);
                    let list = |k: &str| -> Vec<String> {
                        t.get(k)
                            .and_then(toml::Value::as_array)
                            .map(|a| {
                                a.iter()
                                    .filter_map(|v| v.as_str().map(str::to_owned))
                                    .collect()
                            })
                            .unwrap_or_default()
                    };
                    saved.push(LiveTool {
                        pattern: pattern_of(&get("pattern").unwrap_or_default())
                            .map_err(|e| format!("{}: {e}", file.display()))?,
                        description: get("description").unwrap_or_default(),
                        drivers: list("drivers"),
                        grants: list("grants")
                            .iter()
                            .filter_map(|g| serde_json::from_value(json!(g)).ok())
                            .collect(),
                        saved: true,
                        via: get("via"),
                        approved: t
                            .get("approved")
                            .and_then(toml::Value::as_bool)
                            .unwrap_or(false),
                    });
                }
            }
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
            Err(e) => return Err(format!("{}: {e}", file.display())),
        }
        let mut inner = self.lock();
        inner.tools.retain(|t| !t.saved);
        inner.tools.extend(saved);
        inner.file = Some(file.to_owned());
        Ok(())
    }

    /// A registry holding what `file` saved.
    pub fn open(file: &Path) -> Result<Self, String> {
        let live = Self::default();
        live.bind(file)?;
        Ok(live)
    }

    /// Writes the saved tools to the bound file, through a rename so a crash leaves the old one.
    fn persist(inner: &Inner) -> Result<(), String> {
        let Some(file) = &inner.file else {
            return Err("there is no config file to save to".into());
        };
        let rows: Vec<toml::Value> = inner
            .tools
            .iter()
            .filter(|t| t.saved)
            .map(|t| {
                let mut row = toml::Table::new();
                row.insert("pattern".into(), t.pattern.to_string().into());
                row.insert("description".into(), t.description.clone().into());
                row.insert("drivers".into(), t.drivers.clone().into());
                row.insert(
                    "grants".into(),
                    t.grants
                        .iter()
                        .map(|c| c.as_str().to_owned())
                        .collect::<Vec<_>>()
                        .into(),
                );
                row.insert("approved".into(), t.approved.into());
                if let Some(v) = &t.via {
                    row.insert("via".into(), v.clone().into());
                }
                row.into()
            })
            .collect();
        let mut doc = toml::Table::new();
        doc.insert("tool".into(), rows.into());
        let body = toml::to_string_pretty(&doc).map_err(|e| e.to_string())?;
        if let Some(dir) = file.parent() {
            std::fs::create_dir_all(dir).map_err(|e| format!("{}: {e}", dir.display()))?;
        }
        let tmp = file.with_extension("toml.tmp");
        std::fs::write(&tmp, body)
            .and_then(|()| std::fs::rename(&tmp, file))
            .map_err(|e| format!("{}: {e}", file.display()))
    }

    /// One request `{action: add|list|remove|allow, ...}`, from the keyboard (`via` None) or an MCP client.
    pub fn apply(&self, request: &Value, via: Option<&str>) -> Result<Value, String> {
        let action = request.get("action").and_then(Value::as_str).unwrap_or("");
        let pattern = || {
            let text = request
                .get("pattern")
                .and_then(Value::as_str)
                .ok_or("name the tool, such as tea or bash(tea *)")?;
            pattern_of(text)
        };
        let mut inner = self.lock();
        match action {
            "list" => {
                Ok(json!({ "tools": inner.tools.iter().map(LiveTool::row).collect::<Vec<_>>() }))
            }
            "add" => {
                let pattern = pattern()?;
                if inner.tools.iter().any(|t| t.pattern == pattern) {
                    return Err(format!(
                        "{pattern} is already added: remove it first to change it"
                    ));
                }
                let drivers = strings(request.get("drivers"));
                if drivers
                    .iter()
                    .any(|a| a.is_empty() || a.contains(char::is_whitespace))
                {
                    return Err("a driver name is one word".into());
                }
                let mut grants = Vec::new();
                for g in strings(request.get("grants")) {
                    grants.push(serde_json::from_value(json!(g)).map_err(|_| format!("{g:?} is not a capability (repo_read, repo_write, shell, network, delegate, network_write, git_merge, destructive_tool)"))?);
                }
                let description = request
                    .get("description")
                    .and_then(Value::as_str)
                    .unwrap_or("")
                    .to_owned();
                if description.chars().any(char::is_control) || description.len() > 300 {
                    return Err("the description is one line of at most 300 characters".into());
                }
                let tool = LiveTool {
                    pattern,
                    description,
                    drivers,
                    grants,
                    saved: request
                        .get("save")
                        .and_then(Value::as_bool)
                        .unwrap_or(false),
                    via: via.map(str::to_owned),
                    approved: via.is_none(),
                };
                inner.tools.push(tool.clone());
                if tool.saved {
                    if let Err(e) = Self::persist(&inner) {
                        inner.tools.pop();
                        return Err(e);
                    }
                }
                Ok(json!({ "tool": tool.row() }))
            }
            "remove" => {
                let pattern = pattern()?;
                let at = inner
                    .tools
                    .iter()
                    .position(|t| t.pattern == pattern)
                    .ok_or_else(|| format!("{pattern} is not added"))?;
                let gone = inner.tools.remove(at);
                if gone.saved {
                    Self::persist(&inner)?;
                }
                Ok(json!({ "removed": gone.pattern.to_string() }))
            }
            "allow" => {
                if via.is_some() {
                    return Err(
                        "a tool is allowed at the keyboard: type /tool allow <tool> in busfactory"
                            .into(),
                    );
                }
                let pattern = pattern()?;
                let tool = inner
                    .tools
                    .iter_mut()
                    .find(|t| t.pattern == pattern)
                    .ok_or_else(|| format!("{pattern} is not added"))?;
                tool.approved = true;
                let (row, saved) = (tool.row(), tool.saved);
                if saved {
                    Self::persist(&inner)?;
                }
                Ok(json!({ "tool": row }))
            }
            other => Err(format!(
                "unknown tool action {other:?}: want add, list, remove or allow"
            )),
        }
    }

    /// The text after `/tool`: `add tea`, `list`, `remove tea`, `allow tea`.
    pub fn run_line(&self, args: &str, via: Option<&str>) -> Result<String, String> {
        let mut w = words(args)?.into_iter();
        let usage = "/tool add <tool> [--desc text] [--drivers a,b] [--grants cap,..] [--save] | list | remove <tool> | allow <tool>";
        let action = w.next().ok_or(usage)?;
        let mut request = json!({ "action": action });
        let mut positional = None;
        while let Some(word) = w.next() {
            let mut value = |what: &str| w.next().ok_or(format!("{word} needs {what}"));
            match word.as_str() {
                "--desc" => request["description"] = json!(value("a text")?),
                "--drivers" => {
                    request["drivers"] = json!(value("names")?
                        .split(',')
                        .map(str::trim)
                        .collect::<Vec<_>>())
                }
                "--grants" => {
                    request["grants"] = json!(value("capabilities")?
                        .split(',')
                        .map(str::trim)
                        .collect::<Vec<_>>())
                }
                "--save" => request["save"] = json!(true),
                _ if word.starts_with("--") => {
                    return Err(format!("unknown option {word}: {usage}"))
                }
                _ if positional.is_none() => positional = Some(word),
                _ => return Err(format!("{word}: one tool at a time. {usage}")),
            }
        }
        if let Some(p) = positional {
            request["pattern"] = json!(p);
        }
        let answer = self.apply(&request, via)?;
        Ok(match action.as_str() {
            "list" => {
                let rows = answer["tools"].as_array().cloned().unwrap_or_default();
                if rows.is_empty() {
                    "no tools added to this session".to_owned()
                } else {
                    rows.iter()
                        .map(|r| {
                            let scope = if r["drivers"].as_array().is_some_and(|a| !a.is_empty()) {
                                r["drivers"].to_string()
                            } else {
                                "all drivers".into()
                            };
                            let state = if r["approved"] == true {
                                "allowed"
                            } else {
                                "asks (not allowed at the keyboard yet)"
                            };
                            format!(
                                "{} for {scope}, {state}{}",
                                r["pattern"].as_str().unwrap_or(""),
                                if r["saved"] == true { ", saved" } else { "" }
                            )
                        })
                        .collect::<Vec<_>>()
                        .join("\n")
                }
            }
            "remove" => format!("removed {}", answer["removed"].as_str().unwrap_or("")),
            _ => format!(
                "{action} {}",
                answer["tool"]["pattern"].as_str().unwrap_or("")
            ),
        })
    }

    pub fn list(&self) -> Vec<LiveTool> {
        self.lock().tools.clone()
    }

    /// Every pattern `driver` gets from the live tools, approved or not.
    pub fn allow_for(&self, driver: &str) -> Vec<ToolPattern> {
        let inner = self.lock();
        let of = |t: &&LiveTool| t.drivers.is_empty() || t.drivers.iter().any(|a| a == driver);
        inner
            .tools
            .iter()
            .filter(of)
            .map(|t| t.pattern.clone())
            .collect()
    }

    /// The approved patterns: a call they cover skips the prompt, like `[tools] allow`.
    pub fn approved_patterns(&self) -> Vec<ToolPattern> {
        self.lock()
            .tools
            .iter()
            .filter(|t| t.approved)
            .map(|t| t.pattern.clone())
            .collect()
    }

    /// What `driver`'s live tools name as granted, on top of what the tool itself grants.
    pub fn grants_for(&self, driver: &str) -> Vec<Capability> {
        let inner = self.lock();
        inner
            .tools
            .iter()
            .filter(|t| t.drivers.is_empty() || t.drivers.iter().any(|a| a == driver))
            .flat_map(|t| t.grants.iter().copied())
            .collect()
    }

    fn covers(t: &LiveTool, subject: &str) -> bool {
        t.pattern
            .spec
            .as_deref()
            .is_some_and(|spec| spec_matches(spec, subject))
    }

    /// Some subject is matched by a tool nobody approved at the keyboard and by no approved one.
    pub fn holds(&self, subjects: &[String]) -> bool {
        let inner = self.lock();
        subjects.iter().any(|s| {
            inner
                .tools
                .iter()
                .any(|t| !t.approved && Self::covers(t, s))
                && !inner.tools.iter().any(|t| t.approved && Self::covers(t, s))
        })
    }

    /// The keyboard allowed the held call for the session: approves the tools that match.
    pub fn approve_matching(&self, subjects: &[String]) -> Vec<String> {
        let mut inner = self.lock();
        let mut done = Vec::new();
        for t in inner.tools.iter_mut().filter(|t| !t.approved) {
            if subjects.iter().any(|s| Self::covers(t, s)) {
                t.approved = true;
                done.push(t.pattern.to_string());
            }
        }
        if inner.tools.iter().any(|t| t.saved) {
            // A failed write leaves the approval for this session only.
            let _ = Self::persist(&inner);
        }
        done
    }
}
