use std::fs;
use std::io::ErrorKind;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};
use serde_json::Value;
use sha2::{Digest, Sha256};

use crate::machine::{self, Machine};
use crate::paths::write_atomic;

pub(crate) const KEY: &str = "WAVE_FACTORY_ADMIT";
const BY_HAND: &str = "change it by hand";

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Enabled {
    pub root: PathBuf,
    pub admit: PathBuf,
    pub settings: PathBuf,
    pub existed: bool,
    pub made_dir: bool,
    pub written_sha: String,
    pub inserted: String,
    pub id: String,
}

pub(crate) fn list_file(state: &Path) -> PathBuf {
    state.join("switch.json")
}

fn saved_dir(state: &Path, id: &str) -> PathBuf {
    state.join("saved").join(id)
}

fn sha(bytes: &[u8]) -> String {
    format!("{:x}", Sha256::digest(bytes))
}

fn quoted(text: &str) -> String {
    Value::from(text).to_string()
}

pub fn enabled(state: &Path) -> Vec<Enabled> {
    fs::read_to_string(list_file(state))
        .ok()
        .and_then(|text| serde_json::from_str(&text).ok())
        .unwrap_or_default()
}

pub fn is_on(state: &Path, project: &str) -> bool {
    enabled(state)
        .iter()
        .any(|entry| entry.root.to_string_lossy() == project)
}

fn store(state: &Path, list: &[Enabled]) -> Result<(), String> {
    if list.is_empty() {
        return match fs::remove_file(list_file(state)) {
            Err(e) if e.kind() != ErrorKind::NotFound => Err(e.to_string()),
            _ => Ok(()),
        };
    }
    let text = serde_json::to_string_pretty(list).map_err(|e| e.to_string())?;
    write_atomic(&list_file(state), text.as_bytes())
}

fn read_text(file: &Path) -> Result<Option<String>, String> {
    match fs::read_to_string(file) {
        Ok(text) => Ok(Some(text)),
        Err(e) if e.kind() == ErrorKind::NotFound => Ok(None),
        Err(e) => Err(format!("cannot read {}: {e}", file.display())),
    }
}

fn gap_after(text: &str, from: usize) -> (&str, bool) {
    let rest = &text[from..];
    let kept = rest.trim_start();
    (&rest[..rest.len() - kept.len()], kept.starts_with('}'))
}

fn insert(text: &str, value: &str) -> Result<(String, String), String> {
    let old: Value = serde_json::from_str(text)
        .map_err(|e| format!("it is not JSON ({e}). Nothing was changed"))?;
    let Some(top) = old.as_object() else {
        return Err("it is not an object. Nothing was changed".into());
    };
    let (key_q, value_q) = (quoted(KEY), quoted(value));
    let (at, fragment) = match top.get("env") {
        None => {
            let open = text
                .find('{')
                .ok_or("it has no object. Nothing was changed")?;
            let (gap, empty) = gap_after(text, open + 1);
            if empty {
                (open + 1, format!("\"env\": {{{key_q}: {value_q}}}"))
            } else if gap.contains('\n') {
                let line = gap.rsplit('\n').next().unwrap_or("");
                let unit = if line.starts_with('\t') { "\t" } else { "  " };
                (
                    open + 1,
                    format!("{gap}\"env\": {{{gap}{unit}{key_q}: {value_q}{gap}}},"),
                )
            } else {
                let space = if gap.is_empty() { "" } else { " " };
                (
                    open + 1 + gap.len(),
                    format!("\"env\": {{{key_q}: {value_q}}},{space}"),
                )
            }
        }
        Some(Value::Object(env)) => {
            if env.contains_key(KEY) {
                return Err(format!("it already sets {KEY} in env. Nothing was changed"));
            }
            let open = (|| -> Option<usize> {
                let bytes = text.as_bytes();
                let (mut depth, mut at) = (0usize, 0usize);
                while at < bytes.len() {
                    match bytes[at] {
                        b'"' => {
                            let start = at + 1;
                            at += 1;
                            while at < bytes.len() && bytes[at] != b'"' {
                                at += if bytes[at] == b'\\' { 2 } else { 1 };
                            }
                            let end = at.min(bytes.len());
                            at += 1;
                            if depth == 1 && text.get(start..end) == Some("env") {
                                let rest = text.get(at..)?;
                                let after = rest.trim_start().strip_prefix(':')?.trim_start();
                                return after.starts_with('{').then(|| text.len() - after.len());
                            }
                            continue;
                        }
                        b'{' | b'[' => depth += 1,
                        b'}' | b']' => depth = depth.saturating_sub(1),
                        _ => {}
                    }
                    at += 1;
                }
                None
            })()
            .ok_or_else(|| {
                format!("its env is written in a way that a program cannot change: {BY_HAND}")
            })?;
            let (gap, empty) = gap_after(text, open + 1);
            if empty {
                (open + 1, format!("{key_q}: {value_q}"))
            } else if gap.contains('\n') {
                (open + 1, format!("{gap}{key_q}: {value_q},"))
            } else {
                let space = if gap.is_empty() { "" } else { " " };
                (open + 1 + gap.len(), format!("{key_q}: {value_q},{space}"))
            }
        }
        Some(_) => return Err("its env is not an object. Nothing was changed".into()),
    };
    let mut new = text.to_string();
    new.insert_str(at, &fragment);
    let mut want = old.clone();
    if let Some(top) = want.as_object_mut() {
        let env = top
            .entry("env")
            .or_insert_with(|| Value::Object(Default::default()));
        if let Some(env) = env.as_object_mut() {
            env.insert(KEY.into(), Value::from(value));
        }
    }
    match serde_json::from_str::<Value>(&new) {
        Ok(parsed) if parsed == want => Ok((new, fragment)),
        _ => Err(format!(
            "it is written in a way that a program cannot change: {BY_HAND}"
        )),
    }
}

pub fn enable(
    state: &Path,
    machine_toml: &Path,
    root: &Path,
    admit: &Path,
) -> Result<Enabled, String> {
    let root = root
        .canonicalize()
        .map_err(|e| format!("cannot read {}: {e}", root.display()))?;
    let machine = Machine::load(machine_toml, machine::total_memory())?;
    let is_protected = machine
        .projects
        .iter()
        .any(|p| p.path.canonicalize().unwrap_or_else(|_| p.path.clone()) == root);
    if !is_protected {
        return Err(format!(
            "{0} is not a protected project: run `wave-factory machine protect {0}` first",
            root.display()
        ));
    }
    let mut list = enabled(state);
    if list.iter().any(|entry| entry.root == root) {
        return Err(format!("{} is already switched on", root.display()));
    }
    let folder = root.join(".claude");
    let settings = root.join(".claude/settings.local.json");
    for part in [&folder, &settings] {
        if part
            .symlink_metadata()
            .is_ok_and(|meta| meta.file_type().is_symlink())
        {
            return Err(format!(
                "{} is a link: nothing is written there",
                part.display()
            ));
        }
    }
    let admit_text = admit
        .to_str()
        .ok_or_else(|| format!("{} is not text", admit.display()))?;
    let before = read_text(&settings)?;
    let (after, inserted) = match &before {
        Some(text) => {
            insert(text, admit_text).map_err(|why| format!("{}: {why}", settings.display()))?
        }
        None => (
            format!(
                "{{\n  \"env\": {{\n    {}: {}\n  }}\n}}\n",
                quoted(KEY),
                quoted(admit_text)
            ),
            String::new(),
        ),
    };
    let id = sha(root.to_string_lossy().as_bytes())[..16].to_string();
    let saved = saved_dir(state, &id);
    let made_dir = before.is_none() && !folder.exists();
    let entry = Enabled {
        root,
        admit: admit.to_path_buf(),
        settings: settings.clone(),
        existed: before.is_some(),
        made_dir,
        written_sha: sha(after.as_bytes()),
        inserted,
        id,
    };
    let done = (|| {
        if let Some(text) = &before {
            write_atomic(&saved.join("settings.local.json"), text.as_bytes())?;
        }
        if let Ok(bytes) = fs::read(machine_toml) {
            write_atomic(&saved.join("machine.toml"), &bytes)?;
        }
        write_atomic(&settings, after.as_bytes())?;
        list.push(entry.clone());
        store(state, &list)
    })();
    if let Err(why) = done {
        match &before {
            Some(text) => {
                let _ = write_atomic(&settings, text.as_bytes());
            }
            None => {
                let _ = fs::remove_file(&settings);
                if made_dir {
                    let _ = fs::remove_dir(&folder);
                }
            }
        }
        let _ = fs::remove_dir_all(&saved);
        let _ = fs::remove_dir(state.join("saved"));
        return Err(why);
    }
    Ok(entry)
}

pub fn disable(state: &Path, machine_toml: &Path, root: &Path) -> Result<Vec<String>, String> {
    let root = root.canonicalize().unwrap_or_else(|_| root.to_path_buf());
    let mut list = enabled(state);
    let Some(at) = list.iter().position(|entry| entry.root == root) else {
        return Err(format!("{} is not switched on", root.display()));
    };
    let entry = list[at].clone();
    let saved = saved_dir(state, &entry.id);
    let kept = read_text(&saved.join("settings.local.json"))?;
    let mut report = Vec::new();
    let file = entry.settings.display().to_string();
    let text_now = read_text(&entry.settings)?;
    let mut put_back: Option<String> = None;
    match text_now {
        None => report.push(format!("{file} was already gone")),
        Some(text) if sha(text.as_bytes()) == entry.written_sha => {
            put_back = kept.clone();
        }
        Some(text) if entry.existed => {
            if text.matches(&entry.inserted).count() != 1 {
                return Err(format!(
                    "{file}: the line of {KEY} was changed by hand, so it is not taken out. Nothing was changed: remove it by hand"
                ));
            }
            let new = text.replacen(&entry.inserted, "", 1);
            let clean = serde_json::from_str::<Value>(&new)
                .is_ok_and(|json| json.get("env").and_then(|env| env.get(KEY)).is_none());
            if !clean {
                return Err(format!(
                    "{file}: taking the line of {KEY} out would leave the file broken. Nothing was changed: remove it by hand"
                ));
            }
            put_back = Some(new);
        }
        Some(text) => {
            let only_ours = serde_json::from_str::<Value>(&text).is_ok_and(|json| {
                json.get("env").and_then(|env| env.get(KEY)).is_some()
                    && json.as_object().is_some_and(|o| o.len() == 1)
                    && json["env"].as_object().is_some_and(|o| o.len() == 1)
            });
            if !only_ours {
                return Err(format!(
                    "{file}: the file this made was changed by hand, so it is not removed. Nothing was changed: {BY_HAND}"
                ));
            }
        }
    }
    match (&put_back, entry.existed) {
        (Some(text), _) => write_atomic(&entry.settings, text.as_bytes())?,
        (None, false) => {
            let _ = fs::remove_file(&entry.settings);
            if entry.made_dir {
                let _ = fs::remove_dir(root.join(".claude"));
            }
        }
        (None, true) => {}
    }
    let same_as_copy = put_back.is_some() && put_back == kept;
    report.push(match (entry.existed, same_as_copy) {
        (false, _) => format!("{file} was made when it was switched on, and is removed again"),
        (true, true) => format!("{file} is identical to the copy taken when it was switched on"),
        (true, false) => format!(
            "{file} differs from the copy taken when it was switched on: only the line of {KEY} was taken out"
        ),
    });
    let machine_now = fs::read(machine_toml).ok();
    let machine_kept = fs::read(saved.join("machine.toml")).ok();
    report.push(if machine_now == machine_kept {
        "machine.toml is identical to the copy taken when it was switched on".to_string()
    } else {
        format!(
            "{} differs from the copy taken when it was switched on (it was not touched here)",
            machine_toml.display()
        )
    });
    let _ = fs::remove_dir_all(&saved);
    let _ = fs::remove_dir(state.join("saved"));
    list.remove(at);
    store(state, &list)?;
    Ok(report)
}
