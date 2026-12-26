use std::io;
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use sha2::{Digest, Sha256};

use crate::persist::fs::{create_private_dir, write_atomic};
use crate::route::compile::plan_hash;

const VERSION: u64 = 1;
const FILE_MAX: u64 = 1024 * 1024;
const DOMAIN: &[u8] = b"busfactory live approval v1\0";

#[derive(Clone, PartialEq, Eq, Debug)]
pub enum Why {
    First,
    Changed(Vec<String>),
    Unreadable(String),
    Project(String),
}

impl Why {
    pub fn refusal(&self, route: &str) -> String {
        let ask = format!(
            "run busfactory route approve {route} at a keyboard, in a terminal; nothing was started"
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
                "route {route} has live stops, and its project cannot be told apart ({why}): {ask}"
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
    approved_at_unix: u64,
    facts: Value,
}

#[derive(Clone, Debug)]
pub struct Approvals {
    file: PathBuf,
}

pub fn needs_approval(plan: &Value) -> bool {
    plan["stops"]
        .as_array()
        .is_some_and(|stops| stops.iter().any(|s| s["live"] == true))
}

fn digest(project: &str, hash: &str) -> String {
    let mut sha = Sha256::new();
    sha.update(DOMAIN);
    sha.update(project.as_bytes());
    sha.update([0]);
    sha.update(hash.as_bytes());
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
                stop["key"].as_str().unwrap_or("?")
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
                            stop["key"].as_str().unwrap_or("?")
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
            stop["key"].as_str().unwrap_or("?")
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
        .map_err(|e| Why::Project(format!("{}: {e}", project.display())))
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
            if !is_hex64(&e.digest) || !hash_ok || e.digest != digest(&e.project, &e.plan_hash) {
                return Err(bad("an entry does not match its own digest".into()));
            }
        }
        Ok(stored.approvals)
    }

    pub fn check(&self, project: &Path, plan: &Value) -> Result<(), Why> {
        let project = project_key(project)?;
        let hash = sealed(plan)?;
        let now = digest(&project, &hash);
        let entries = self.load()?;
        if entries.iter().any(|e| e.digest == now) {
            return Ok(());
        }
        let route = plan["route"]["name"].as_str().unwrap_or_default();
        match entries
            .iter()
            .find(|e| e.project == project && e.route == route)
        {
            Some(before) => Err(Why::Changed(differences(&before.facts, &facts(plan)))),
            None => Err(Why::First),
        }
    }

    pub fn digests(&self, project: &Path, plan: &Value) -> Result<(Option<String>, String), Why> {
        let project = project_key(project)?;
        let now = digest(&project, &sealed(plan)?);
        let route = plan["route"]["name"].as_str().unwrap_or_default();
        let stored = self
            .load()?
            .into_iter()
            .find(|e| e.project == project && e.route == route)
            .map(|e| e.digest);
        Ok((stored, now))
    }

    pub fn grant(&self, project: &Path, plan: &Value) -> io::Result<()> {
        let refused =
            |why: Why| io::Error::new(io::ErrorKind::InvalidInput, why.refusal("this route"));
        let project = project_key(project).map_err(refused)?;
        let hash = sealed(plan).map_err(refused)?;
        let route = plan["route"]["name"]
            .as_str()
            .unwrap_or_default()
            .to_owned();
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
        entries.retain(|e| !(e.project == project && e.route == route));
        entries.push(Entry {
            digest: digest(&project, &hash),
            project,
            route,
            plan_hash: hash,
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

    pub fn review(&self, project: &Path, plan: &Value) -> String {
        let shown = project_key(project).unwrap_or_else(|_| project.display().to_string());
        let route = plan["route"]["name"].as_str().unwrap_or_default();
        let mut out = format!("Route {route}, in {shown}\n");
        out.push_str(&match self.check(project, plan) {
            Ok(()) => "You approved exactly this version already.\n".to_owned(),
            Err(Why::First) => "This is the first approval of this route in this project.\n".to_owned(),
            Err(Why::Changed(what)) => format!(
                "This route changed since you last approved it: {}.\n",
                what.join("; ")
            ),
            Err(Why::Unreadable(why)) => format!(
                "The earlier approvals cannot be trusted ({why}), so this asks as if it were the first.\n"
            ),
            Err(Why::Project(why)) => format!("The project cannot be told apart: {why}.\n"),
        });
        out.push_str(&format!(
            "Permission mode: {}\nBusfactory tools the CLIs get through MCP: {}\n",
            plan["live"]["permission_mode"]
                .as_str()
                .unwrap_or("default"),
            match plan["live"]["mcp"].as_array().filter(|a| !a.is_empty()) {
                Some(tools) => tools
                    .iter()
                    .filter_map(Value::as_str)
                    .collect::<Vec<_>>()
                    .join(", "),
                None => "none".to_owned(),
            }
        ));
        for stop in plan["stops"].as_array().into_iter().flatten() {
            let key = stop["key"].as_str().unwrap_or_default();
            let live = stop["live"] == true;
            out.push_str(&format!(
                "\nStop {key} (driver {}, {})\n",
                stop["driver"].as_str().unwrap_or_default(),
                if live {
                    "a live Claude Code CLI"
                } else {
                    "not live"
                }
            ));
            let sha = stop["prompt"]["sha256"].as_str().unwrap_or_default();
            if let Some(prompt) = plan["prompts"][sha].as_str() {
                out.push_str("  Prompt:\n");
                for line in prompt.lines() {
                    out.push_str(&format!("    {line}\n"));
                }
            }
            if let Some(gate) = stop["gate"].as_str() {
                out.push_str(&format!(
                    "  Gate, a shell command that runs as you: {gate}\n"
                ));
                if runs_a_script(gate) {
                    out.push_str(
                        "  This gate runs a script of the repository: the approval covers the command, not what the script does today.\n",
                    );
                }
            }
        }
        out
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
