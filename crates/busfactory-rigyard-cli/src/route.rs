use std::os::unix::fs::PermissionsExt;
use std::os::unix::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::Command;

use busfactory_rigyard_launch::spec::Level;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use sha2::{Digest, Sha256};

use crate::drive::run_foreground;
use crate::exit::{Fail, Res, ROUTE};
use crate::jobs::SubmitSpec;
use crate::state::{home, refuse_local_work, State};

struct Route {
    program: &'static str,
    prefixes: &'static [&'static [&'static str]],
    cpus: u64,
    memory_gib: u64,
}

const ROUTES: [Route; 4] = [
    Route {
        program: "cargo",
        prefixes: &[&["build"], &["check"], &["clippy"], &["test"], &["nextest"]],
        cpus: 2,
        memory_gib: 4,
    },
    Route {
        program: "pnpm",
        prefixes: &[&["build"], &["test"], &["run", "build"], &["run", "test"]],
        cpus: 2,
        memory_gib: 4,
    },
    Route {
        program: "npm",
        prefixes: &[&["test"], &["run", "build"], &["run", "test"]],
        cpus: 2,
        memory_gib: 4,
    },
    Route {
        program: "pytest",
        prefixes: &[&[]],
        cpus: 1,
        memory_gib: 2,
    },
];

const BEGIN: &str = "# >>> rigyard route >>>\n";
const END: &str = "# <<< rigyard route <<<\n";

#[derive(Serialize, Deserialize)]
struct Tracked {
    path: String,
    kind: String,
    existed: bool,
    before: String,
    after: String,
    backup: Option<String>,
}

#[derive(Serialize, Deserialize)]
struct Manifest {
    shim_dir: String,
    shim_dir_created: bool,
    shims: Vec<String>,
    files: Vec<Tracked>,
}

fn matching(program: &str, args: &[String]) -> Option<&'static Route> {
    let args: Vec<&str> = args
        .iter()
        .map(String::as_str)
        .skip_while(|a| program == "cargo" && a.starts_with('+'))
        .collect();
    ROUTES.iter().find(|route| {
        route.program == program && route.prefixes.iter().any(|prefix| args.starts_with(prefix))
    })
}

fn digest(bytes: &[u8]) -> String {
    Sha256::digest(bytes)
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect()
}

fn quote(text: &str) -> String {
    format!("'{}'", text.replace('\'', "'\\''"))
}

fn is_ours(path: &Path) -> bool {
    std::fs::read_to_string(path)
        .map(|text| text.contains(" route shim "))
        .unwrap_or(false)
}

fn on_path(name: &str) -> Vec<PathBuf> {
    let Some(path) = std::env::var_os("PATH") else {
        return Vec::new();
    };
    std::env::split_paths(&path)
        .map(|dir| dir.join(name))
        .filter(|p| {
            p.metadata()
                .is_ok_and(|m| m.is_file() && m.permissions().mode() & 0o111 != 0)
        })
        .collect()
}

pub fn offrig_shims(programs: &[&str]) -> Vec<(String, PathBuf)> {
    programs
        .iter()
        .filter_map(|name| {
            let first = on_path(name).into_iter().find(|p| !is_ours(p))?;
            let text = std::fs::read(&first).ok()?;
            let head = String::from_utf8_lossy(&text[..text.len().min(4096)]).to_lowercase();
            head.contains("offrig").then(|| ((*name).to_owned(), first))
        })
        .collect()
}

pub fn routed_programs() -> Vec<&'static str> {
    ROUTES.iter().map(|r| r.program).collect()
}

fn manifest_path() -> PathBuf {
    home().join("route/manifest.json")
}

fn read_manifest() -> Res<Option<Manifest>> {
    match std::fs::read_to_string(manifest_path()) {
        Ok(text) => Ok(Some(serde_json::from_str(&text)?)),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(e) => Err(e.into()),
    }
}

fn write_file(path: &Path, bytes: &[u8]) -> Res<()> {
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent)?;
    }
    let temp = path.with_extension("rigyard-new");
    std::fs::write(&temp, bytes)?;
    if let Ok(meta) = std::fs::metadata(path) {
        std::fs::set_permissions(&temp, meta.permissions())?;
    }
    std::fs::rename(&temp, path)?;
    Ok(())
}

pub fn install(
    shim_dir: &Path,
    commands: &[String],
    shell_rcs: &[PathBuf],
    settings: &[PathBuf],
) -> Res<Vec<String>> {
    refuse_local_work()?;
    if read_manifest()?.is_some() {
        return Err(Fail::new(
            ROUTE,
            "the routing is installed already; run rigyard route uninstall first",
        ));
    }
    let known = routed_programs();
    let names: Vec<String> = if commands.is_empty() {
        known.iter().map(|s| (*s).to_owned()).collect()
    } else {
        commands.to_vec()
    };
    for name in &names {
        if !known.contains(&name.as_str()) {
            return Err(Fail::new(
                ROUTE,
                format!(
                    "{name} is not a command rigyard routes; the choices are {}",
                    known.join(", ")
                ),
            ));
        }
    }
    let refs: Vec<&str> = names.iter().map(String::as_str).collect();
    if let Some((name, path)) = offrig_shims(&refs).first() {
        return Err(Fail::new(
            ROUTE,
            format!(
                "{name} already resolves to {}, which looks like an offrig shim. Two wrappers for one command would fight over it: remove that one first (offrig shim uninstall) or leave {name} out with --command",
                path.display()
            ),
        ));
    }
    let exe = std::env::current_exe()?;
    let shim_dir = std::path::absolute(shim_dir)?;
    for name in &names {
        if shim_dir.join(name).exists() {
            return Err(Fail::new(
                ROUTE,
                format!(
                    "{} exists already and is not ours to overwrite",
                    shim_dir.join(name).display()
                ),
            ));
        }
    }
    let block = format!(
        "{BEGIN}export PATH={}:\"$PATH\"\n{END}",
        quote(&shim_dir.display().to_string())
    );
    let backups = home().join("route/backups");
    let mut tracked = Vec::new();
    let mut writes: Vec<(PathBuf, Vec<u8>)> = Vec::new();
    let mut note = |path: &Path, kind: &str, next: Vec<u8>, old: Option<Vec<u8>>| -> Res<()> {
        let backup = match &old {
            Some(bytes) => {
                std::fs::create_dir_all(&backups)?;
                let file = backups.join(format!("{}.orig", tracked.len()));
                std::fs::write(&file, bytes)?;
                Some(file.display().to_string())
            }
            None => None,
        };
        tracked.push(Tracked {
            path: std::path::absolute(path)?.display().to_string(),
            kind: kind.to_owned(),
            existed: old.is_some(),
            before: old.as_deref().map(digest).unwrap_or_default(),
            after: digest(&next),
            backup,
        });
        writes.push((std::path::absolute(path)?, next));
        Ok(())
    };
    for rc in shell_rcs {
        let old = std::fs::read(rc).ok();
        let mut next = old.clone().unwrap_or_default();
        if !next.is_empty() && !next.ends_with(b"\n") {
            next.push(b'\n');
        }
        next.extend_from_slice(block.as_bytes());
        note(rc, "shell_rc", next, old)?;
    }
    for file in settings {
        let old = std::fs::read(file).ok();
        let mut value: Value = match &old {
            Some(bytes) => serde_json::from_slice(bytes).map_err(|e| {
                Fail::new(
                    ROUTE,
                    format!("{} is not JSON, so I leave it alone: {e}", file.display()),
                )
            })?,
            None => json!({}),
        };
        let hooks = value
            .as_object_mut()
            .ok_or_else(|| Fail::new(ROUTE, format!("{} is not a JSON object", file.display())))?
            .entry("hooks")
            .or_insert_with(|| json!({}));
        hooks
            .as_object_mut()
            .ok_or_else(|| Fail::new(ROUTE, "hooks in the settings is not an object"))?
            .entry("PreToolUse")
            .or_insert_with(|| json!([]))
            .as_array_mut()
            .ok_or_else(|| Fail::new(ROUTE, "hooks.PreToolUse in the settings is not a list"))?
            .push(json!({
                "matcher": "Bash",
                "hooks": [{"type": "command", "command": format!("{} route hook", quote(&exe.display().to_string()))}]
            }));
        let mut text = serde_json::to_string_pretty(&value)?;
        text.push('\n');
        note(file, "claude_settings", text.into_bytes(), old)?;
    }
    let shim_dir_created = !shim_dir.exists();
    std::fs::create_dir_all(&shim_dir)?;
    for name in &names {
        let path = shim_dir.join(name);
        std::fs::write(
            &path,
            format!(
                "#!/bin/sh\nexec {} route shim {name} -- \"$@\"\n",
                quote(&exe.display().to_string())
            ),
        )?;
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o755))?;
    }
    for (path, bytes) in &writes {
        write_file(path, bytes)?;
    }
    let manifest = Manifest {
        shim_dir: shim_dir.display().to_string(),
        shim_dir_created,
        shims: names.clone(),
        files: tracked,
    };
    write_file(
        &manifest_path(),
        serde_json::to_string_pretty(&manifest)?.as_bytes(),
    )?;
    Ok(vec![format!(
        "installed {} shims in {} and changed {} files; undo it with rigyard route uninstall",
        names.len(),
        shim_dir.display(),
        manifest.files.len()
    )])
}

pub fn uninstall() -> Res<(Vec<String>, Vec<String>)> {
    let Some(mut manifest) = read_manifest()? else {
        return Ok((vec!["nothing is installed".into()], Vec::new()));
    };
    let mut said = Vec::new();
    let mut warned = Vec::new();
    let mut refused = Vec::new();
    let mut left = Vec::new();
    for file in manifest.files {
        let path = PathBuf::from(&file.path);
        let current = std::fs::read(&path).ok();
        if current.as_deref().map(digest).as_deref() == Some(file.after.as_str()) {
            match &file.backup {
                Some(backup) => write_file(&path, &std::fs::read(backup)?)?,
                None => std::fs::remove_file(&path)?,
            }
            continue;
        }
        let text = current.as_deref().map(String::from_utf8_lossy);
        let block_at = text.as_ref().and_then(|t| {
            let start = t.find(BEGIN)?;
            let end = t[start..].find(END)? + start + END.len();
            Some((start, end))
        });
        match (file.kind.as_str(), text, block_at) {
            ("shell_rc", Some(text), Some((start, end))) => {
                let mut kept = text.to_string();
                kept.replace_range(start..end, "");
                write_file(&path, kept.as_bytes())?;
                warned.push(format!(
                    "{} changed since install; I removed only my block from it",
                    path.display()
                ));
            }
            _ => {
                refused.push(format!(
                    "{} changed since install and I cannot take my change out of it safely, so I left it as it is",
                    path.display()
                ));
                left.push(file);
            }
        }
    }
    let shim_dir = PathBuf::from(&manifest.shim_dir);
    for name in &manifest.shims {
        let path = shim_dir.join(name);
        match std::fs::read_to_string(&path) {
            Ok(_) if is_ours(&path) => std::fs::remove_file(&path)?,
            Ok(_) => warned.push(format!(
                "{} is not the shim I wrote, so I left it",
                path.display()
            )),
            Err(_) => {}
        }
    }
    if manifest.shim_dir_created {
        let _ = std::fs::remove_dir(&shim_dir);
    }
    if left.is_empty() {
        std::fs::remove_file(manifest_path())?;
        let _ = std::fs::remove_dir_all(home().join("route/backups"));
        let _ = std::fs::remove_dir(home().join("route"));
        said.push("uninstalled".into());
        return Ok((said, warned));
    }
    manifest.files = left;
    manifest.shims = Vec::new();
    write_file(
        &manifest_path(),
        serde_json::to_string_pretty(&manifest)?.as_bytes(),
    )?;
    warned.extend(refused);
    Err(Fail::new(ROUTE, warned.join("\n")))
}

pub fn status() -> Res<Value> {
    let Some(manifest) = read_manifest()? else {
        return Ok(json!({"installed": false, "files": []}));
    };
    let files: Vec<Value> = manifest
        .files
        .iter()
        .map(|file| {
            let now = std::fs::read(&file.path).ok().map(|b| digest(&b));
            let state = match now.as_deref() {
                Some(d) if d == file.after => "as installed",
                Some(_) => "changed",
                None => "missing",
            };
            json!({"path": file.path, "kind": file.kind, "state": state})
        })
        .collect();
    let shims: Vec<Value> = manifest
        .shims
        .iter()
        .map(|name| {
            let path = Path::new(&manifest.shim_dir).join(name);
            let state = if is_ours(&path) {
                "as installed"
            } else {
                "changed"
            };
            json!({"name": name, "state": state})
        })
        .collect();
    Ok(json!({"installed": true, "shim_dir": manifest.shim_dir, "files": files, "shims": shims}))
}

pub fn shim(name: &str, args: &[String]) -> Res<i32> {
    const GIB: u64 = 1 << 30;
    let real = on_path(name)
        .into_iter()
        .find(|p| !is_ours(p))
        .ok_or_else(|| Fail::new(127, format!("{name}: command not found")))?;
    let bypass = std::env::var_os("RIGYARD_BYPASS").is_some_and(|v| !v.is_empty())
        || std::env::var_os("RIGYARD_JOB").is_some();
    let route = if bypass { None } else { matching(name, args) };
    let Some(route) = route else {
        return Err(Fail::new(
            127,
            Command::new(&real).arg0(name).args(args).exec().to_string(),
        ));
    };
    let mut state = State::open().map_err(|e| {
        Fail::new(
            e.code,
            format!("{e}; set RIGYARD_BYPASS=1 to run {name} directly"),
        )
    })?;
    let cwd = std::env::current_dir()?;
    let mut argv = vec![real.display().to_string()];
    argv.extend(args.iter().cloned());
    run_foreground(
        &mut state,
        &SubmitSpec {
            argv,
            project: cwd.file_name().map_or_else(
                || "default".to_owned(),
                |n| n.to_string_lossy().into_owned(),
            ),
            cwd: cwd.display().to_string(),
            client: Some(std::env::var("RIGYARD_CLIENT").unwrap_or_else(|_| "shim".into())),
            priority: busfactory_rigyard_journal::schema::Priority::Normal,
            nano_cpus: route.cpus * 1_000_000_000,
            memory_bytes: route.memory_gib * GIB,
            host: None,
            idempotency_key: None,
            queue_timeout: None,
            timeout: 86_400,
        },
        Level::Reduced,
    )
}

pub fn hook(input: &str) -> Option<String> {
    if std::env::var_os("RIGYARD_BYPASS").is_some_and(|v| !v.is_empty()) {
        return None;
    }
    let value: Value = serde_json::from_str(input).ok()?;
    if value["tool_name"] != "Bash" {
        return None;
    }
    let command = value["tool_input"]["command"].as_str()?;
    if command
        .chars()
        .any(|c| "|&;<>`$()\n\\\"'*?{}[]~#!=".contains(c))
    {
        return None;
    }
    let words: Vec<String> = command.split_whitespace().map(str::to_owned).collect();
    let (program, args) = words.split_first()?;
    matching(program, args)?;
    let exe = std::env::current_exe().ok()?;
    Some(
        json!({"hookSpecificOutput": {
            "hookEventName": "PreToolUse",
            "permissionDecision": "ask",
            "permissionDecisionReason": "this build or test goes through rigyard so it waits for capacity",
            "updatedInput": {"command": format!(
                "{} run --client claude-code -- {command}",
                quote(&exe.display().to_string())
            )}
        }})
        .to_string(),
    )
}
