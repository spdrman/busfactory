use std::collections::BTreeMap;
use std::io;
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use sha2::{Digest, Sha256};

use super::project::{acts, project_files, Act, ActKind, PROJECT_ENTRIES};
use crate::persist::fs::{create_private_dir, write_atomic};
use crate::route::compile::plan_hash;
use crate::route::cost_words::{stops_once, CostOf};
use crate::shown::{boxed, columns, fitted, for_a_shell, quoted};

const VERSION: u64 = 1;
const FILE_MAX: u64 = 1024 * 1024;
const LINES_SHOWN: usize = 40;
const ACTS_SHOWN: usize = 10;
const COST_LIMIT: &str = "A limit on the cost counts every try of a stop and what was spent before a restart. It is Claude Code's own estimate, checked after each message, so every CLI that is working can go over it by one message, and it never fires if Claude Code reports no cost.";
const NOT_COVERED: &str = "It does not cover your own settings (~/.claude), managed settings, plugins installed outside this folder, a CLAUDE.md or a .claude folder above the top of this repository (or above this folder when there is no .git) or in an outer repository, folders beside this one or behind a symlink that a CLI goes into, what the main checkout of a git worktree has besides its skills, agents, commands and settings.local.json, files that a CLAUDE.md imports, .claude/workflows, or scripts and programs that a hook, a gate or a skill starts from elsewhere.";
const DOMAIN: &[u8] = b"busfactory live approval v1\0";

#[derive(Clone, PartialEq, Eq, Debug)]
pub enum Why {
    First,
    Changed(Vec<String>),
    Unreadable(String),
    Project(String),
}

impl Why {
    pub fn refusal(&self, route: &str, project: &Path) -> String {
        format!("{}; nothing was started", self.asks(route, project))
    }

    pub fn asks(&self, route: &str, project: &Path) -> String {
        let project = project
            .canonicalize()
            .unwrap_or_else(|_| project.to_owned());
        let ask = format!(
            "run busfactory route approve {route} --cwd {} at a keyboard, in a terminal",
            for_a_shell(&project.to_string_lossy())
        );
        match self {
            Why::First => format!("route {route} has live stops and nobody approved it here: {ask}"),
            Why::Changed(what) => format!(
                "route {route} has live stops and changed since it was approved ({}): {ask}",
                what.join("; ")
            ),
            Why::Unreadable(why) => format!(
                "route {route} has live stops, and the approvals cannot be trusted ({why}), so it asks again: {ask}"
            ),
            Why::Project(why) => format!(
                "route {route} has live stops, and its project cannot be used ({why}). Once that is fixed, {ask}"
            ),
        }
    }
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Stored {
    version: u64,
    approvals: Vec<Entry>,
}

#[derive(Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Entry {
    digest: String,
    project: String,
    route: String,
    plan_hash: String,
    files: BTreeMap<String, String>,
    approved_at_unix: u64,
    facts: Value,
}

#[derive(Clone, Debug)]
pub struct Approvals {
    file: PathBuf,
    pub entries: usize,
}

pub fn needs_approval(plan: &Value) -> bool {
    plan["stops"]
        .as_array()
        .is_some_and(|stops| stops.iter().any(|s| s["live"] == true))
}

fn digest(project: &str, hash: &str, files: &BTreeMap<String, String>) -> String {
    let mut sha = Sha256::new();
    sha.update(DOMAIN);
    sha.update(project.as_bytes());
    sha.update([0]);
    sha.update(hash.as_bytes());
    for (path, content) in files {
        for part in [path, content] {
            sha.update([0]);
            sha.update(part.as_bytes());
        }
    }
    sha.finalize().iter().map(|b| format!("{b:02x}")).collect()
}

fn is_hex64(text: &str) -> bool {
    text.len() == 64 && text.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'))
}

fn facts(plan: &Value) -> Value {
    let stops: Vec<Value> = plan["stops"]
        .as_array()
        .into_iter()
        .flatten()
        .filter(|s| s["live"] == true)
        .map(|s| {
            json!({
                "key": s["key"],
                "driver": s["driver"],
                "driver_sha256": s["driver_sha256"],
                "prompt_sha256": s["prompt"]["sha256"],
                "gate": s["gate"],
            })
        })
        .collect();
    json!({
        "permission_mode": plan["live"]["permission_mode"],
        "mcp": plan["live"]["mcp"],
        "stops": stops,
    })
}

fn differences(before: &Value, now: &Value) -> Vec<String> {
    let mut out = Vec::new();
    for key in ["permission_mode", "mcp"] {
        if before[key] != now[key] {
            out.push(format!("{key} changed"));
        }
    }
    let list = |v: &Value| v["stops"].as_array().cloned().unwrap_or_default();
    let (old, new) = (list(before), list(now));
    for stop in &new {
        match old.iter().find(|o| o["key"] == stop["key"]) {
            None => out.push(format!(
                "stop {} is new",
                quoted(stop["key"].as_str().unwrap_or("?"))
            )),
            Some(o) => {
                for (field, what) in [
                    ("prompt_sha256", "prompt"),
                    ("driver_sha256", "driver"),
                    ("gate", "gate"),
                ] {
                    if o[field] != stop[field] {
                        out.push(format!(
                            "the {what} of stop {} changed",
                            quoted(stop["key"].as_str().unwrap_or("?"))
                        ));
                    }
                }
            }
        }
    }
    for stop in old
        .iter()
        .filter(|o| !new.iter().any(|n| n["key"] == o["key"]))
    {
        out.push(format!(
            "stop {} is gone",
            quoted(stop["key"].as_str().unwrap_or("?"))
        ));
    }
    if out.is_empty() {
        out.push("the route file or its drivers changed".to_owned());
    }
    out
}

fn project_key(project: &Path) -> Result<String, Why> {
    std::fs::canonicalize(project)
        .map(|p| p.to_string_lossy().into_owned())
        .map_err(|e| Why::Project(format!("{}: {e}", quoted(&project.to_string_lossy()))))
}

fn loaded(project: &str, entries: usize) -> Result<BTreeMap<String, String>, Why> {
    let files = project_files(Path::new(project), entries).map_err(Why::Project)?;
    Ok(files.into_iter().map(|f| (f.path, f.sha256)).collect())
}

fn sealed(plan: &Value) -> Result<String, Why> {
    let hash = plan_hash(plan);
    if plan["plan_hash"] != hash.as_str() {
        return Err(Why::Changed(vec![
            "the plan does not match its hash: it was edited after it was planned".into(),
        ]));
    }
    Ok(hash)
}

impl Approvals {
    pub fn in_state(state: &Path) -> Self {
        Self {
            file: state.join("live").join("approvals.json"),
            entries: PROJECT_ENTRIES,
        }
    }

    fn load(&self) -> Result<Vec<Entry>, Why> {
        let bad = |why: String| Why::Unreadable(why);
        let meta = match std::fs::symlink_metadata(&self.file) {
            Ok(m) => m,
            Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(Vec::new()),
            Err(e) => return Err(bad(format!("{}: {e}", self.file.display()))),
        };
        if !meta.is_file() {
            return Err(bad(format!(
                "{} is not a regular file",
                self.file.display()
            )));
        }
        if meta.len() > FILE_MAX {
            return Err(bad(format!("{} is too big", self.file.display())));
        }
        #[cfg(unix)]
        {
            use std::os::unix::fs::{MetadataExt, PermissionsExt};
            if meta.permissions().mode() & 0o022 != 0 {
                return Err(bad(format!(
                    "{} can be written by others",
                    self.file.display()
                )));
            }
            if meta.uid() != rustix::process::getuid().as_raw() {
                return Err(bad(format!("{} is not this user's", self.file.display())));
            }
        }
        let text = std::fs::read_to_string(&self.file)
            .map_err(|e| bad(format!("{}: {e}", self.file.display())))?;
        let versioned: Value = serde_json::from_str(&text).map_err(|e| bad(e.to_string()))?;
        if versioned["version"] != VERSION {
            return Err(bad(format!(
                "version {}, this build reads {VERSION}",
                versioned["version"]
            )));
        }
        let stored: Stored = serde_json::from_value(versioned).map_err(|e| bad(e.to_string()))?;
        for e in &stored.approvals {
            let hash_ok = e.plan_hash.strip_prefix("sha256:").is_some_and(is_hex64);
            if !is_hex64(&e.digest)
                || !hash_ok
                || e.digest != digest(&e.project, &e.plan_hash, &e.files)
            {
                return Err(bad("an entry does not match its own digest".into()));
            }
        }
        Ok(stored.approvals)
    }

    pub fn check(&self, project: &Path, plan: &Value) -> Result<(), Why> {
        let project = project_key(project)?;
        let files = loaded(&project, self.entries)?;
        let hash = sealed(plan)?;
        let now = digest(&project, &hash, &files);
        let entries = self.load()?;
        if entries.iter().any(|e| e.digest == now) {
            return Ok(());
        }
        let route = plan["route"]["name"].as_str().unwrap_or_default();
        match entries
            .iter()
            .find(|e| e.project == project && e.route == route)
        {
            Some(before) => {
                let mut what = Vec::new();
                if before.plan_hash != hash {
                    what = differences(&before.facts, &facts(plan));
                }
                for (path, content) in &files {
                    match before.files.get(path) {
                        None => what.push(format!("{} is new", quoted(path))),
                        Some(old) if old != content => {
                            what.push(format!("{} changed", quoted(path)));
                        }
                        Some(_) => {}
                    }
                }
                let gone = before.files.keys().filter(|p| !files.contains_key(*p));
                what.extend(gone.map(|p| format!("{} is gone", quoted(p))));
                Err(Why::Changed(what))
            }
            None => Err(Why::First),
        }
    }

    pub fn seen(&self, project: &Path, plan: &Value) -> Result<String, Why> {
        let project = project_key(project)?;
        let files = loaded(&project, self.entries)?;
        Ok(digest(&project, &sealed(plan)?, &files))
    }

    pub fn digests(&self, project: &Path, plan: &Value) -> Result<(Option<String>, String), Why> {
        let now = self.seen(project, plan)?;
        let project = project_key(project)?;
        let route = plan["route"]["name"].as_str().unwrap_or_default();
        let stored = self
            .load()?
            .into_iter()
            .find(|e| e.project == project && e.route == route)
            .map(|e| e.digest);
        Ok((stored, now))
    }

    pub fn grant(&self, project: &Path, plan: &Value, seen: &str) -> io::Result<()> {
        let route = plan["route"]["name"]
            .as_str()
            .unwrap_or_default()
            .to_owned();
        let refused =
            |why: Why| io::Error::new(io::ErrorKind::InvalidInput, why.refusal(&route, project));
        let key = project_key(project).map_err(refused)?;
        let files = loaded(&key, self.entries).map_err(refused)?;
        let hash = sealed(plan).map_err(refused)?;
        let digest = digest(&key, &hash, &files);
        if digest != seen {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "a file changed while you were reading, so nothing was approved: look at it again",
            ));
        }
        let dir = self
            .file
            .parent()
            .ok_or_else(|| io::Error::other("no directory"))?;
        create_private_dir(dir)?;
        let mut entries = match self.load() {
            Ok(entries) => entries,
            Err(_) => {
                self.set_aside()?;
                Vec::new()
            }
        };
        entries.retain(|e| !(e.project == key && e.route == route));
        entries.push(Entry {
            digest,
            project: key,
            route,
            plan_hash: hash,
            files,
            approved_at_unix: SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .map_or(0, |d| d.as_secs()),
            facts: facts(plan),
        });
        let text = serde_json::to_string(&Stored {
            version: VERSION,
            approvals: entries,
        })
        .map_err(io::Error::other)?;
        write_atomic(&self.file, text)
    }

    fn set_aside(&self) -> io::Result<()> {
        if std::fs::symlink_metadata(&self.file).is_err() {
            return Ok(());
        }
        let name = self
            .file
            .file_name()
            .unwrap_or_default()
            .to_string_lossy()
            .into_owned();
        let mut target = self.file.with_file_name(format!("{name}.superseded"));
        let mut n = 0;
        while std::fs::symlink_metadata(&target).is_ok() {
            n += 1;
            target = self.file.with_file_name(format!("{name}.superseded.{n}"));
        }
        std::fs::rename(&self.file, target)
    }

    pub fn review(&self, project: &Path, plan: &Value, all: bool) -> (String, bool) {
        let most = if all { usize::MAX } else { LINES_SHOWN };
        let text = |v: &Value| v.as_str().unwrap_or_default().to_owned();
        let shown = project_key(project).unwrap_or_else(|_| project.display().to_string());
        let mut out = format!(
            "Route {}, in {}\n",
            quoted(&text(&plan["route"]["name"])),
            quoted(&shown)
        );
        out.push_str(&match self.check(project, plan) {
            Ok(()) => "You approved exactly this version already.\n".to_owned(),
            Err(Why::First) => "This is the first approval of this route in this project.\n".to_owned(),
            Err(Why::Changed(what)) => format!(
                "This route changed since you last approved it: {}.\n",
                what.join("; ")
            ),
            Err(Why::Unreadable(why)) => format!(
                "The earlier approvals cannot be trusted ({}), so this asks as if it were the first.\n",
                quoted(&why)
            ),
            Err(Why::Project(why)) => format!("The project cannot be used: {why}.\n"),
        });
        out.push_str(
            "Everything between borders or quotes comes from files, not from busfactory.\n",
        );

        let stops: Vec<&Value> = plan["stops"].as_array().into_iter().flatten().collect();
        out.push_str("\n== What runs or is allowed without asking you again ==\n");
        let mut acting: Vec<Act> = Vec::new();
        for stop in &stops {
            let Some(gate) = stop["gate"].as_str() else {
                continue;
            };
            let key = text(&stop["key"]);
            out.push_str(&format!(
                "GATE of stop {}, a shell command that runs as you:\n{}",
                quoted(&key),
                boxed(gate, usize::MAX)
            ));
            if runs_a_script(gate) {
                out.push_str("  This gate runs a script of the repository: the approval covers the command, not what the script does today.\n");
            }
            if gate.chars().any(|c| matches!(c, '\u{590}'..='\u{8ff}' | '\u{fb1d}'..='\u{fdff}' | '\u{fe70}'..='\u{fefc}')) {
                out.push_str("  This gate has letters that are written from right to left: your terminal may show it in another order than it runs.\n");
            }
            acting.push(Act {
                kind: ActKind::Gate,
                from: key,
                text: gate.to_owned(),
            });
        }
        let files = project_files(Path::new(&shown), self.entries);
        let from_files = files.as_ref().map(|f| acts(f, most)).unwrap_or_default();
        out.push_str(&from_files.detail);
        let some =
            |n: usize, one: &str, more: &str| format!("{n} {}", if n == 1 { one } else { more });
        let looked_at = format!(
            "{} (hooks, permissions, servers and every other key) and {} (the keys at the start, and commands marked with !){}",
            some(from_files.settings_files, "settings file", "settings files"),
            some(
                from_files.text_files,
                "skill, agent and command file",
                "skill, agent and command files"
            ),
            if from_files.other_files == 0 {
                String::new()
            } else {
                format!(
                    ", and {} that your yes covers without looking for commands in it",
                    some(from_files.other_files, "other file", "other files")
                )
            }
        );
        acting.extend(from_files.all);
        acting.sort_by_key(|act| act.kind);
        if acting.is_empty() {
            out.push_str(&format!(
                "No gate in the route. No hook, command or permission rule in what was looked at: {looked_at}.\n"
            ));
        } else {
            out.push_str(&format!("Looked at: {looked_at}.\n"));
        }

        let list = |v: &Value| {
            let all: Vec<String> = v
                .as_array()
                .into_iter()
                .flatten()
                .filter_map(|t| t.as_str().map(quoted))
                .collect();
            if all.is_empty() {
                "none".to_owned()
            } else {
                all.join(", ")
            }
        };
        let journey = plan["live"]["max_cost_usd"].as_f64();
        let journey = journey.map_or("No cost limit.".to_owned(), |usd| {
            stops_once(&format!("~${usd:.2}"), &CostOf::LiveOnly(plan))
        });
        out.push_str(&format!(
            "\n== The stops ==\nBusfactory tools the CLIs get through MCP: {}\nThis journey: {journey}\n{COST_LIMIT}\n",
            list(&plan["live"]["mcp"]),
        ));
        for stop in &stops {
            let live = stop["live"] == true;
            out.push_str(&format!(
                "\nStop {} (driver {}, {})\n",
                quoted(&text(&stop["key"])),
                quoted(&text(&stop["driver"])),
                if live {
                    "a live Claude Code CLI"
                } else {
                    "not live"
                }
            ));
            if live {
                let held = &stop["invocation"];
                out.push_str(&format!(
                    "  Permission mode: {}\n  Tools it has: {}\n  Model: {}, from {}\n  Cost: {}\n",
                    text(&held["permission_mode"]),
                    list(&held["tools"]),
                    held["model"].as_str().map_or("not set".to_owned(), quoted),
                    text(&held["model_from"]),
                    held["max_cost_usd"]
                        .as_f64()
                        .map_or("No cost limit.".to_owned(), |usd| {
                            stops_once(&format!("~${usd:.2}"), &CostOf::OneDriver)
                        })
                ));
                if held["not_held"].as_array().is_some_and(|n| !n.is_empty()) {
                    out.push_str(&format!(
                        "  The driver also sets, and a live CLI does NOT hold: {}\n",
                        list(&held["not_held"])
                    ));
                }
                let denied: Vec<&str> = held["denied_tools"]
                    .as_array()
                    .into_iter()
                    .flatten()
                    .filter_map(Value::as_str)
                    .collect();
                if !denied.is_empty() {
                    out.push_str("  Refused even so:\n");
                    out.push_str(&boxed(&denied.join("\n"), most));
                }
                out.push_str("  The driver's instructions:\n");
                out.push_str(&boxed(&text(&held["instructions"]), most));
            }
            if let Some(prompt) = plan["prompts"][text(&stop["prompt"]["sha256"])].as_str() {
                out.push_str("  Prompt:\n");
                out.push_str(&boxed(prompt, most));
            }
        }

        out.push_str("\n== What the CLI itself loads from this project ==\n");
        match &files {
            Err(why) => out.push_str(&format!("These files cannot be approved: {why}\n")),
            Ok(files) if all => {
                for file in files {
                    out.push_str(&format!(
                        "  {}, {} bytes, sha256 {}\n{}",
                        quoted(&file.path),
                        file.bytes.len(),
                        &file.sha256[..12],
                        boxed(&String::from_utf8_lossy(&file.bytes), most)
                    ));
                }
            }
            Ok(files) => out.push_str(&format!(
                "  {}, {} bytes together: type all to see every one of them\n",
                some(files.len(), "file", "files"),
                files.iter().map(|f| f.bytes.len()).sum::<usize>()
            )),
        }
        out.push_str(&format!(
            "Your yes covers these files as they are now, and a change asks again. {NOT_COVERED}\n"
        ));

        let many = |kinds: &[ActKind]| acting.iter().filter(|a| kinds.contains(&a.kind)).count();
        let rules = many(&[ActKind::Rule, ActKind::Refusal]);
        out.push_str(&format!(
            "\nOnce more, this runs or is allowed without asking you again: {}, {}, {}, {}\n",
            some(many(&[ActKind::Gate]), "gate", "gates"),
            some(
                many(&[ActKind::Hook]),
                "hook or command",
                "hooks or commands"
            ),
            some(rules, "permission rule", "permission rules"),
            some(many(&[ActKind::Setting]), "other setting", "other settings"),
        ));
        let listed = if all { usize::MAX } else { ACTS_SHOWN };
        for act in acting.iter().take(listed) {
            let label = match act.kind {
                ActKind::Gate => "GATE",
                ActKind::Hook => "HOOK",
                ActKind::Setting => "SETTING",
                ActKind::Rule | ActKind::Refusal => "RULE",
            };
            let start = format!("  {label:<7} {}: ", fitted(&act.from, 28));
            let left = 78usize.saturating_sub(columns(&start));
            out.push_str(&format!("{start}{}\n", fitted(&act.text, left)));
        }
        let hidden = acting.get(listed..).unwrap_or_default();
        if !hidden.is_empty() {
            out.push_str(&format!(
                "  and {} more, type all to see them\n",
                hidden.len()
            ));
        }
        let unseen = hidden
            .iter()
            .any(|a| !matches!(a.kind, ActKind::Rule | ActKind::Refusal));
        (out, unseen)
    }
}

fn runs_a_script(gate: &str) -> bool {
    gate.split_whitespace().any(|word| {
        let word = word.trim_matches(|c| matches!(c, '"' | '\'' | ';' | '(' | ')'));
        word.starts_with("./")
            || word.starts_with("../")
            || word.contains('/') && !word.starts_with('/') && !word.starts_with('-')
            || [".sh", ".py", ".js", ".rb", ".pl", ".ps1"]
                .iter()
                .any(|e| word.ends_with(e))
    })
}
