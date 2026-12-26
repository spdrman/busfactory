//! The `driver` subcommands that need no engine: list, show, new, validate and where
//! (06 section 1). `driver import` is C1.5.

use std::fs;
use std::io::{IsTerminal, Write};
use std::path::{Path, PathBuf};

use busfactory_core::config::{self, Config};
use busfactory_core::driver::def::{model_str, to_json, to_markdown};
use busfactory_core::driver::discover::{discover, project_root, scope_dirs, Discovered};
use busfactory_core::driver::validate::{validate_path, Report, ValidateCx};
use busfactory_core::persist::paths::{project_dir, Paths};
use busfactory_core::skill::{self, SkillSet};
use busfactory_core::{AccountName, BusfactoryError, DriverName, ModelRef, Scope};
use busfactory_provider::ProviderRegistry;
use serde_json::{json, Value};

use crate::cli::{DriverCmd, Global};
use crate::driver_track;
use crate::providers::{os_factories, provider_configs};

/// What every subcommand starts from: where definitions live and the config that says so.
pub(crate) struct Env {
    pub(crate) cwd: PathBuf,
    user_dir: PathBuf,
    config: Config,
    pub(crate) paths: Paths,
}

impl Env {
    pub(crate) fn load(g: &Global) -> Result<Self, BusfactoryError> {
        let cwd = g.project_dir()?;
        let paths = g.paths()?;
        let loaded = config::load(
            &paths.config_file(),
            Some(&project_dir(&cwd).join("settings.toml")),
        )?;
        for w in &loaded.warnings {
            eprintln!("busfactory: warning: {w}");
        }
        Ok(Self {
            user_dir: paths.config.join("drivers"),
            cwd,
            config: loaded.config,
            paths,
        })
    }

    /// The skills of the project, the user and `skills.extra_dirs`.
    pub(crate) fn skill_set(&self) -> SkillSet {
        let extra = self.dirs(&self.config.skills.extra_dirs);
        skill::discover(&self.cwd, Some(&self.paths.config.join("skills")), &extra)
    }

    /// The `skills:` of the definitions that live under `only` (all of them without it) against
    /// the skills that exist. Discovery warnings are left out: `driver validate` has its own.
    pub(crate) fn driver_skill_report(&self, only: Option<&Path>) -> Report {
        let defs = discover(
            None,
            &self.cwd,
            Some(&self.user_dir),
            &self.extra_dirs(),
            &self.dirs(&self.config.drivers.trusted_dirs),
        )
        .map(|f| f.drivers)
        .unwrap_or_default();
        let under = only.map(|o| self.cwd.join(o));
        let wanted = defs.values().filter(|d| match (&d.source.path, &under) {
            (Some(p), Some(o)) => p.starts_with(o),
            (Some(_), None) => true,
            (None, _) => false,
        });
        skill::check_drivers(wanted, &self.skill_set())
    }

    /// `drivers.extra_dirs` or `drivers.trusted_dirs`, relative to the project.
    fn dirs(&self, listed: &[String]) -> Vec<PathBuf> {
        listed.iter().map(|d| self.cwd.join(d)).collect()
    }

    fn extra_dirs(&self) -> Vec<PathBuf> {
        self.dirs(&self.config.drivers.extra_dirs)
    }

    pub(crate) fn discover(&self, g: &Global) -> Result<Discovered, BusfactoryError> {
        let found = discover(
            g.drivers.as_deref(),
            &self.cwd,
            Some(&self.user_dir),
            &self.extra_dirs(),
            &self.dirs(&self.config.drivers.trusted_dirs),
        )
        .map_err(|e| BusfactoryError::Usage(e.to_string()))?;
        for w in &found.warnings {
            eprintln!("busfactory: warning: {w}");
        }
        Ok(found)
    }
}

pub fn driver(cmd: &DriverCmd, g: &Global) -> Result<u8, BusfactoryError> {
    let env = Env::load(g)?;
    match cmd {
        DriverCmd::List { names } => list(&env, g, *names),
        DriverCmd::Show { name } => show(&env, g, name),
        DriverCmd::New { name } => new(&env, name),
        DriverCmd::Validate { path } => validate(&env, g, path.as_deref()),
        DriverCmd::Where => where_(&env, g),
        DriverCmd::Import { dir } => import(&env, g, dir),
        DriverCmd::Stats { name, last } => driver_track::stats(&env, g, name, *last),
        DriverCmd::Eval {
            name,
            cases,
            timeout,
            plan,
            expect,
        } => driver_track::eval(
            &env,
            g,
            name,
            cases.as_deref(),
            *timeout,
            *plan,
            expect.as_deref(),
        ),
    }
}

/// `driver import <dir>`: copies the definitions into `.busfactory/drivers/` with their hooks turned off
/// and prints every hook with its command text (09 section 6).
fn import(env: &Env, g: &Global, dir: &Path) -> Result<u8, BusfactoryError> {
    use busfactory_core::driver::import::{import, Outcome};
    let from = env.cwd.join(dir);
    let to = project_dir(&env.cwd).join("drivers");
    let done = import(&from, &to).map_err(BusfactoryError::Usage)?;
    if g.json {
        let rows: Vec<Value> = done
            .iter()
            .map(|i| {
                let (status, detail) = match &i.outcome {
                    Outcome::Copied(p) => ("copied", p.display().to_string()),
                    Outcome::Skipped(why) => ("skipped", why.clone()),
                };
                json!({
                    "file": i.file,
                    "status": status,
                    "detail": detail,
                    "hooks": i.hooks.iter().map(|h| json!({
                        "event": h.event, "matcher": h.matcher, "text": h.text, "enabled": false,
                    })).collect::<Vec<_>>(),
                })
            })
            .collect();
        println!("{}", Value::Array(rows));
        return Ok(0);
    }
    for i in &done {
        match &i.outcome {
            Outcome::Copied(p) => println!("imported {} -> {}", i.file.display(), p.display()),
            Outcome::Skipped(why) => println!("skipped {}: {why}", i.file.display()),
        }
        for h in &i.hooks {
            let matcher = h
                .matcher
                .as_deref()
                .map_or(String::new(), |m| format!(" [{m}]"));
            println!("  hook DISABLED {}{matcher}: {}", h.event, h.text);
        }
    }
    if done.iter().any(|i| !i.hooks.is_empty()) {
        println!("hooks are off. To turn one on, read it and rename `disabled_hooks` to `hooks` in the file.");
    }
    if done.is_empty() {
        println!("no definitions (*.md) in {}", from.display());
    }
    Ok(0)
}

pub(crate) fn scope_name(s: &Scope) -> &'static str {
    match s {
        Scope::Cli => "cli",
        Scope::Project => "project",
        Scope::User => "user",
        Scope::Extra(_) => "extra",
        Scope::Builtin => "builtin",
    }
}

fn list(env: &Env, g: &Global, names: bool) -> Result<u8, BusfactoryError> {
    let found = env.discover(g)?;
    if names {
        for name in found.drivers.keys() {
            println!("{name}");
        }
        return Ok(0);
    }
    let rows: Vec<Value> = found
        .drivers
        .values()
        .map(|d| {
            let full = to_json(d);
            json!({
                "name": d.name.as_str(),
                "scope": scope_name(&d.source.scope),
                "path": d.source.path,
                "role": full["role"],
                "model": model_str(&d.model),
                "tools": full.get("tools"),
                "description": d.description,
            })
        })
        .collect();
    if g.json {
        println!("{}", Value::Array(rows));
    } else {
        for r in &rows {
            let text = |k: &str| r[k].as_str().unwrap_or("-").to_owned();
            println!(
                "{}\t{}\t{}\t{}\t{}",
                text("name"),
                text("scope"),
                text("role"),
                text("model"),
                text("description")
            );
        }
    }
    Ok(0)
}

fn show(env: &Env, g: &Global, name: &str) -> Result<u8, BusfactoryError> {
    let wanted = DriverName::new(name).map_err(|e| BusfactoryError::Usage(e.to_string()))?;
    let found = env.discover(g)?;
    let def = found
        .drivers
        .get(&wanted)
        .ok_or_else(|| BusfactoryError::Usage(format!("no driver named {wanted}")))?;
    if g.json {
        println!(
            "{}",
            serde_json::to_string_pretty(&to_json(def)).map_err(std::io::Error::other)?
        );
    } else {
        print!("{}", to_markdown(def));
    }
    Ok(0)
}

fn new(env: &Env, name: &str) -> Result<u8, BusfactoryError> {
    let name = DriverName::new(name).map_err(|e| BusfactoryError::Usage(e.to_string()))?;
    // A project gets its own definition (it is meant for version control); with no project
    // it goes in the user scope.
    let dir = match project_root(&env.cwd) {
        Some(root) => root.join(".busfactory/drivers"),
        None => env.user_dir.clone(),
    };
    fs::create_dir_all(&dir)?;
    let path = dir.join(format!("{name}.md"));
    let template = format!(
        "---\nname: {name}\ndescription: Say when the lead should hand a task to this driver.\n\
         role: driver\nmodel: inherit\ntools: [read, grep, glob, ls]\n---\n\n\
         Say what this driver does and how it reports back.\n"
    );
    let mut file = fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(&path)
        .map_err(|e| match e.kind() {
            std::io::ErrorKind::AlreadyExists => {
                BusfactoryError::Usage(format!("{} already exists", path.display()))
            }
            _ => e.into(),
        })?;
    file.write_all(template.as_bytes())?;
    drop(file);
    println!("wrote {}", path.display());

    // Without a terminal there is nobody to edit it, so leave the template where it is.
    let editor = std::env::var("VISUAL")
        .ok()
        .filter(|e| !e.is_empty())
        .or_else(|| std::env::var("EDITOR").ok().filter(|e| !e.is_empty()));
    let Some(editor) = editor.filter(|_| std::io::stdin().is_terminal()) else {
        return Ok(0);
    };
    let mut words = editor.split_whitespace();
    let status = std::process::Command::new(words.next().unwrap_or("vi"))
        .args(words)
        .arg(&path)
        .status()?;
    if !status.success() {
        return Ok(1);
    }
    let report = check(env, &path)?;
    print_report(&report);
    Ok(if report.ok { 0 } else { 12 })
}

/// Validates `path` against the configured accounts, the providers this binary has, the tools
/// and the hook commands (relative to the project).
fn check(env: &Env, path: &Path) -> Result<Report, BusfactoryError> {
    let cfg = &env.config;
    let mut accounts = vec![AccountName("fake".into())];
    accounts.extend(
        cfg.accounts
            .iter()
            .map(|a| AccountName(a.name.as_str().into())),
    );

    // "Resolves on some account": the fake account and every enabled one. A provider this
    // build does not have cannot be asked, so its accounts give the benefit of the doubt.
    let configs = provider_configs(&cfg.accounts, &cfg.providers, &env.paths)?;
    // Only model names are resolved here, so Vertex's token source is never asked.
    let registry =
        ProviderRegistry::new(&os_factories(&busfactory_core::Redactor::new()), &configs)?;
    let mut ids = vec!["fake"];
    ids.extend(
        cfg.accounts
            .iter()
            .filter(|a| a.enabled)
            .map(|a| a.provider.as_str()),
    );
    let providers: Vec<_> = ids.iter().map(|id| registry.get(id).ok()).collect();
    let resolves = |r: &ModelRef| {
        providers.iter().any(|p| {
            p.as_ref()
                .is_none_or(|p| p.resolve_model(r, &cfg.models).is_some())
        })
    };
    let project = project_root(&env.cwd).unwrap_or(&env.cwd);
    let cx = ValidateCx {
        accounts: &accounts,
        model_resolves: &resolves,
        project_dir: project,
    };
    Ok(validate_path(path, &cx))
}

fn validate(env: &Env, g: &Global, path: Option<&Path>) -> Result<u8, BusfactoryError> {
    let mut report = match path {
        Some(p) => check(env, p)?,
        None => {
            let mut all = Report::default();
            // A scope nobody has created yet is empty, not an error.
            let dirs = scope_dirs(&env.cwd, Some(&env.user_dir), &env.extra_dirs());
            for (_, dir) in dirs.iter().filter(|(_, d)| d.is_dir()) {
                all.merge(check(env, dir)?);
            }
            // A skill name nobody defines, or one defined in two scopes, fails like a bad field.
            all.merge(env.skill_set().findings);
            all
        }
    };
    report.merge(env.driver_skill_report(path));
    if g.json {
        println!(
            "{}",
            serde_json::to_string(&report).map_err(std::io::Error::other)?
        );
    } else {
        print_report(&report);
    }
    Ok(if report.ok { 0 } else { 12 })
}

pub(crate) fn print_report(report: &Report) {
    for (kind, list) in [("error", &report.errors), ("warning", &report.warnings)] {
        for f in list {
            let path = f
                .path
                .as_deref()
                .map_or("-".into(), |p| p.display().to_string());
            println!("{kind}: {path}: {}: {}", f.field, f.message);
        }
    }
    if report.ok {
        println!("ok");
    }
}

fn where_(env: &Env, g: &Global) -> Result<u8, BusfactoryError> {
    let mut rows: Vec<(&str, Option<PathBuf>)> = Vec::new();
    let dirs = scope_dirs(&env.cwd, Some(&env.user_dir), &env.extra_dirs());
    if !dirs.iter().any(|(s, _)| *s == Scope::Project) {
        rows.push(("project", None));
    }
    rows.extend(dirs.into_iter().map(|(s, d)| (scope_name(&s), Some(d))));
    rows.push(("builtin", None));
    if g.json {
        let list: Vec<Value> = rows
            .iter()
            .map(|(scope, dir)| {
                json!({ "scope": scope, "path": dir, "exists": dir.as_ref().map(|d| d.is_dir()) })
            })
            .collect();
        println!("{}", Value::Array(list));
    } else {
        for (scope, dir) in &rows {
            match dir {
                Some(d) => println!("{scope}\t{}", d.display()),
                None if *scope == "builtin" => println!("{scope}\t(compiled in)"),
                None => println!("{scope}\t(no project here)"),
            }
        }
    }
    Ok(0)
}
