//! The `config` subcommands, which need no engine.

use std::io::IsTerminal;
use std::sync::Arc;

use busfactory_core::config;
use busfactory_core::persist::paths::project_dir;
use busfactory_core::{BusfactoryError, Redactor};
use serde_json::json;

use crate::account::{self, Io};
use crate::cli::{AccountCmd, ConfigCmd, Global};
use crate::keychain::OsKeychain;

/// One line of human output with escape sequences and control characters taken out: route
/// text comes from files, some of them someone else's.
fn out(line: String) {
    println!("{}", busfactory_core::text::strip_ansi(&line));
}

/// The account commands against the real keychain, environment, terminal and providers.
pub fn account(cmd: &AccountCmd, g: &Global, redactor: &Redactor) -> Result<u8, BusfactoryError> {
    let stdin = std::io::stdin();
    // `--oauth` never reads the key from stdin, and its paste fallback reads a line itself, so
    // the lock stays free for it.
    let oauth_add = matches!(cmd, AccountCmd::Add(a) if a.oauth);
    let mut input: Box<dyn std::io::Read> = if oauth_add {
        Box::new(std::io::empty())
    } else {
        Box::new(stdin.lock())
    };
    let mut stdout = std::io::stdout().lock();
    let ask = || rpassword::prompt_password("key (input hidden): ");
    let mut io = Io {
        paths: g.paths()?,
        keychain: Arc::new(OsKeychain),
        factories: crate::providers::os_factories(redactor),
        env: Arc::new(|v| std::env::var(v).ok()),
        redactor: redactor.clone(),
        oauth: match cmd {
            AccountCmd::Add(a) if a.oauth => {
                crate::oauth::definition(&a.provider, a.base_url.as_deref()).map(|def| {
                    let tty = std::io::stdin().is_terminal();
                    let mut login = crate::oauth::Login::new(def);
                    (login.open_browser, login.paste) = (tty, tty);
                    login.redactor = redactor.clone();
                    Arc::new(login) as Arc<dyn busfactory_core::OAuthFlow>
                })
            }
            _ => None,
        },
        cancel: None,
        stdin: &mut input,
        prompt: std::io::stdin().is_terminal().then_some(&ask),
        out: &mut stdout,
    };
    account::run(cmd, g.json, &mut io)
}

/// `route list`: the routes of `.busfactory/routes` and the user config (01 section 8.4), by
/// name, the project's winning a name both have. `--names` is the helper the completion scripts
/// call: names only.
pub fn route_list(g: &Global, names: bool) -> Result<u8, BusfactoryError> {
    let dirs = busfactory_core::route::dirs(&g.project_dir()?, Some(&g.paths()?.config));
    let found = busfactory_core::route::list(&dirs);
    if names {
        // A refused bundle's row is named after its file, which is nothing to complete.
        for f in found
            .iter()
            .filter(|f| f.bundle.is_none() || f.parsed.is_ok())
        {
            println!("{}", f.name);
        }
        return Ok(0);
    }
    if g.json {
        let rows: Vec<_> = found
            .iter()
            .map(|f| {
                let mut row = match &f.parsed {
                    Ok(w) => json!({
                        "name": f.name,
                        "path": f.path,
                        "description": w.description,
                        "stops": w.stops.iter().map(|s| s.driver.as_str()).collect::<Vec<_>>(),
                    }),
                    Err(e) => json!({"name": f.name, "path": f.path, "error": e.to_string()}),
                };
                row["scope"] = json!(f.scope);
                row["bundle"] = json!(f.bundle);
                row["source"] = json!(f.source());
                let runner = f.runner();
                row["runnable"] = json!(runner.is_ok());
                match (&f.parsed, &runner) {
                    (_, Ok(r)) => row["runner"] = json!(r),
                    (Ok(_), Err(why)) => row["not_runnable"] = json!(why),
                    _ => {}
                }
                row
            })
            .collect();
        println!("{}", json!(rows));
        return Ok(0);
    }
    // name, description, stops, source; a broken file or a gate from a bundle says so instead.
    for f in &found {
        let (name, source) = (&f.name, f.source());
        match (&f.parsed, f.runner()) {
            (Ok(w), Ok(runner)) => {
                let drivers: Vec<&str> = w.stops.iter().map(|s| s.driver.as_str()).collect();
                let on = if runner == "scheduler" {
                    " (runs on the scheduler)"
                } else {
                    ""
                };
                out(format!(
                    "{name}\t{}{on}\t{}\t{source}",
                    w.description,
                    drivers.join(" > ")
                ));
            }
            (Ok(_), Err(why)) => out(format!("{name}\t(not runnable: {why})\t\t{source}")),
            (Err(e), _) => out(format!(
                "{name}\t(invalid: {e})\t{}\t{source}",
                f.path.display()
            )),
        }
    }
    Ok(0)
}

/// `busfactory init`: puts the four shipped routes in `.busfactory/routes/`, leaving any file that is
/// already there alone.
pub fn init(g: &Global) -> Result<u8, BusfactoryError> {
    let dir = busfactory_core::route::dirs(&g.project_dir()?, None).remove(0);
    std::fs::create_dir_all(&dir)?;
    let mut wrote = Vec::new();
    for (name, text) in busfactory_core::route::EXAMPLES {
        let path = dir.join(format!("{name}.toml"));
        if path.exists() {
            continue;
        }
        std::fs::write(&path, text)?;
        wrote.push(path);
    }
    if !g.json {
        eprintln!(
            "with a busfactory session open, drivers tell it about depot passengers with `busfactory depot run --register` (docs/depot/DRIVERS.md)"
        );
    }
    if g.json {
        println!("{}", json!({ "routes": wrote }));
    } else if wrote.is_empty() {
        println!("{} already has the example routes", dir.display());
    } else {
        for p in &wrote {
            println!("wrote {}", p.display());
        }
    }
    Ok(0)
}

pub fn config(cmd: &ConfigCmd, g: &Global) -> Result<u8, BusfactoryError> {
    let paths = g.paths()?;
    let user = paths.config_file();
    let project = project_dir(&g.project_dir()?).join("settings.toml");
    match cmd {
        ConfigCmd::Path => {
            if g.json {
                println!("{}", json!({ "user": user, "project": project }));
            } else {
                println!("user\t{}", user.display());
                println!("project\t{}", project.display());
            }
        }
        ConfigCmd::Show => {
            let mut loaded = config::load(&user, Some(&project))?;
            crate::env::apply_limits(&mut loaded.config, |v| std::env::var(v).ok())?;
            for w in &loaded.warnings {
                eprintln!("busfactory: warning: {w}");
            }
            if g.json {
                println!(
                    "{}",
                    serde_json::to_string_pretty(&loaded.config).map_err(std::io::Error::other)?
                );
            } else {
                print!(
                    "{}",
                    toml::to_string_pretty(&loaded.config).map_err(std::io::Error::other)?
                );
            }
        }
        ConfigCmd::Init => {
            let text = toml::to_string_pretty(&config::Config::default())
                .map_err(std::io::Error::other)?;
            if let Some(dir) = user.parent() {
                std::fs::create_dir_all(dir)?;
            }
            let mut file = std::fs::OpenOptions::new()
                .write(true)
                .create_new(true)
                .open(&user)?;
            std::io::Write::write_all(
                &mut file,
                format!(
                    "# busfactory config: every value shown is the default (07 section 3).\n{text}"
                )
                .as_bytes(),
            )?;
            println!("wrote {}", user.display());
        }
        ConfigCmd::Validate => {
            let loaded = config::load(&user, Some(&project))?;
            for w in &loaded.warnings {
                eprintln!("busfactory: warning: {w}");
            }
            if g.json {
                println!("{}", json!({ "ok": true, "warnings": loaded.warnings }));
            } else {
                println!("ok");
            }
        }
        ConfigCmd::Edit => {
            // `$EDITOR` may carry arguments ("code -w"), so the shell splits it; the path is
            // passed as $1 and never spliced into the script.
            let editor = std::env::var("EDITOR")
                .ok()
                .filter(|e| !e.trim().is_empty())
                .unwrap_or_else(|| "vi".into());
            if let Some(dir) = user.parent() {
                std::fs::create_dir_all(dir)?;
            }
            let status = std::process::Command::new("sh")
                .arg("-c")
                .arg(format!("{editor} \"$1\""))
                .arg("sh")
                .arg(&user)
                .status()?;
            if !status.success() {
                return Err(std::io::Error::other(format!("{editor}: {status}")).into());
            }
            // A config that no longer parses is exit 3 now, not at the next run.
            let loaded = config::load(&user, Some(&project))?;
            for w in &loaded.warnings {
                eprintln!("busfactory: warning: {w}");
            }
        }
    }
    Ok(0)
}

/// `route validate [<name> | <path>]`: the roster is whatever driver discovery finds, so a
/// route naming a project driver passes in that project. With no argument, every `*.toml` in
/// both route directories is checked, hidden names included. Exit 12 on errors, as
/// `driver validate` does; warnings leave it at 0.
pub fn route_validate(g: &Global, target: Option<&str>) -> Result<u8, BusfactoryError> {
    use busfactory_core::route::{self, bundle, Problem};
    let cwd = g.project_dir()?;
    let dirs = route::dirs(&cwd, Some(&g.paths()?.config));
    // What to check: (the path to report, the name, the text, the bundle it came from). A bundle
    // that is refused is an error on its own path.
    let mut units: Vec<(std::path::PathBuf, String, String, Option<String>)> = Vec::new();
    let mut errors: Vec<(std::path::PathBuf, Problem)> = Vec::new();
    let problem = |message: String| Problem {
        stop: None,
        field: None,
        message,
    };
    let add_bundle = |path: std::path::PathBuf, units: &mut Vec<_>, errors: &mut Vec<_>| {
        let file = path.file_name().map(|f| f.to_string_lossy().into_owned());
        match bundle::read_file(&path, &Redactor::new()) {
            Ok(b) => units.extend(
                b.routes
                    .into_iter()
                    .map(|(n, t)| (path.clone(), n, t, file.clone())),
            ),
            Err(e) => errors.push((path, problem(format!("bundle refused: {e}")))),
        }
    };
    match target {
        Some(t) if t.ends_with(&format!(".{}", bundle::EXTENSION)) => {
            add_bundle(cwd.join(t), &mut units, &mut errors)
        }
        Some(t)
            if t.ends_with(".toml")
                || t.contains(std::path::MAIN_SEPARATOR)
                || cwd.join(t).is_file() =>
        {
            let path = cwd.join(t);
            let stem = path
                .file_stem()
                .and_then(|s| s.to_str())
                .unwrap_or_default()
                .to_owned();
            let text = std::fs::read_to_string(&path)
                .map_err(|e| BusfactoryError::Usage(format!("{}: {e}", path.display())))?;
            units.push((path, stem, text, None));
        }
        Some(name) => {
            let found = route::list(&dirs)
                .into_iter()
                .find(|f| f.name == name)
                .ok_or_else(|| {
                    BusfactoryError::Usage(format!(
                        "no route named {name} (busfactory route list)"
                    ))
                })?;
            let text = found.text.clone().ok_or_else(|| {
                let why = found
                    .parsed
                    .as_ref()
                    .err()
                    .map(ToString::to_string)
                    .unwrap_or_default();
                BusfactoryError::Usage(format!("{}: {why}", found.path.display()))
            })?;
            units.push((found.path, found.name, text, found.bundle));
        }
        None => {
            for dir in &dirs {
                let Ok(read) = std::fs::read_dir(dir) else {
                    continue;
                };
                let mut here: Vec<_> = read.flatten().map(|e| e.path()).collect();
                here.sort();
                for path in here {
                    if path.extension().is_some_and(|x| x == "toml") {
                        let stem = path
                            .file_stem()
                            .and_then(|s| s.to_str())
                            .unwrap_or_default()
                            .to_owned();
                        let text = std::fs::read_to_string(&path).map_err(|e| {
                            BusfactoryError::Usage(format!("{}: {e}", path.display()))
                        })?;
                        units.push((path, stem, text, None));
                    } else if path.extension().is_some_and(|x| x == bundle::EXTENSION) {
                        add_bundle(path, &mut units, &mut errors);
                    }
                }
            }
        }
    }
    let env = crate::driver_cmd::Env::load(g)?;
    let drivers = env.discover(g)?.drivers;
    let roster: Vec<_> = drivers.keys().cloned().collect();
    // The tools saved to the config count as granting what they grant (#477).
    let live =
        busfactory_core::live_tools::LiveTools::open(&g.paths()?.config.join("live-tools.toml"))
            .map_err(BusfactoryError::Usage)?;
    let mut warnings = Vec::new();
    for (path, stem, text, from) in &units {
        let mut v = route::validate(text, stem, &roster);
        // A stop that requires what its driver can't do (#283) is an error too.
        if let Ok(wf) = route::Route::parse(stem, text) {
            v.errors
                .extend(route::compile::capability_problems(&wf, &drivers, &live));
        }
        let tag = |list: Vec<Problem>| {
            list.into_iter()
                .map(|p| (path.clone(), p))
                .collect::<Vec<_>>()
        };
        errors.extend(tag(v.errors));
        warnings.extend(tag(v.warnings));
        // A gate from a bundle is someone else's shell command: listed, never run, until trusted.
        if let (Some(b), Ok(w)) = (from, route::Route::parse(stem, text)) {
            if let Some(i) = w.stops.iter().position(|s| s.gate.is_some()) {
                warnings.push((
                    path.clone(),
                    Problem {
                        stop: Some(i + 1),
                        field: Some("gate".into()),
                        message: format!(
                            "{stem} comes from the bundle {b} and has a gate, so it does not run until you trust it: busfactory route install {} --allow gates",
                            path.display()
                        ),
                    },
                ));
            }
        }
    }
    let row = |(path, p): &(std::path::PathBuf, busfactory_core::route::Problem)| json!({"path": path, "stop": p.stop, "field": p.field, "message": p.message});
    let ok = errors.is_empty();
    if g.json {
        let report = json!({
            "ok": ok,
            "errors": errors.iter().map(row).collect::<Vec<_>>(),
            "warnings": warnings.iter().map(row).collect::<Vec<_>>(),
        });
        println!("{report}");
    } else {
        for (kind, list) in [("error", &errors), ("warning", &warnings)] {
            for (path, p) in list {
                let stop = p.stop.map_or(String::new(), |n| format!("stop {n}: "));
                let field = p
                    .field
                    .as_deref()
                    .map_or(String::new(), |f| format!("{f}: "));
                out(format!(
                    "{kind}: {}: {stop}{field}{}",
                    path.display(),
                    p.message
                ));
            }
        }
        if ok {
            println!("ok");
        }
    }
    Ok(if ok { 0 } else { 12 })
}

/// `route show <name>`: the route as it will run, from whichever directory wins the name.
pub fn route_show(g: &Global, name: &str) -> Result<u8, BusfactoryError> {
    let dirs = busfactory_core::route::dirs(&g.project_dir()?, Some(&g.paths()?.config));
    let found = busfactory_core::route::list(&dirs)
        .into_iter()
        .find(|f| f.name == name)
        .ok_or_else(|| {
            BusfactoryError::Usage(format!(
                "no route named {name} (busfactory route list)"
            ))
        })?;
    let (path, source) = (found.path.clone(), found.source());
    let not_runnable = found.runner().err();
    let w = found
        .parsed
        .map_err(|e| BusfactoryError::Usage(format!("{}: {e}", path.display())))?;
    let on_fail = |retries: u32| (retries > 0).then(|| format!("retry:{retries}"));
    if g.json {
        let stops: Vec<_> = w
            .stops
            .iter()
            .map(|s| {
                let mut stop = json!({"driver": s.driver.as_str(), "prompt": s.prompt});
                if let Some(g) = &s.gate {
                    stop["gate"] = json!(g);
                }
                if let Some(r) = on_fail(s.retries) {
                    stop["on_fail"] = json!(r);
                }
                stop
            })
            .collect();
        let mut shown = json!({"name": w.name, "path": path, "description": w.description, "stops": stops, "source": source});
        if let Some(why) = &not_runnable {
            shown["not_runnable"] = json!(why);
        }
        println!("{shown}");
        return Ok(0);
    }
    out(format!("{}  ({}, {source})", w.name, path.display()));
    if let Some(why) = &not_runnable {
        out(format!("not runnable: {why}"));
    }
    if !w.description.is_empty() {
        out(w.description.clone());
    }
    for (i, s) in w.stops.iter().enumerate() {
        out(format!("\nstep {}: {}", i + 1, s.driver));
        for line in s.prompt.trim_end().lines() {
            out(format!("  {line}"));
        }
        if let Some(gate) = &s.gate {
            out(format!("  gate: {gate}"));
        }
        if let Some(r) = on_fail(s.retries) {
            out(format!("  on_fail: {r}"));
        }
    }
    Ok(0)
}

/// `route pack <name>... -o <file>.busfactory`: the named routes (whichever source wins each
/// name), byte for byte, in one bundle named after the file. `--with-drivers` adds the project or
/// user definition of each driver the stops name (built-ins need nothing).
pub fn route_pack(
    g: &Global,
    names: &[String],
    output: &std::path::Path,
    description: &str,
    with_drivers: bool,
    force: bool,
    redactor: &Redactor,
) -> Result<u8, BusfactoryError> {
    use busfactory_core::agent::Scope;
    use busfactory_core::route::{self, bundle};
    let usage = |m: String| BusfactoryError::Usage(format!("route pack: {m}"));
    let stem = output
        .file_name()
        .and_then(|f| f.to_str())
        .and_then(|f| f.strip_suffix(&format!(".{}", bundle::EXTENSION)))
        .filter(|s| !s.is_empty())
        .ok_or_else(|| {
            usage(format!(
                "{} is not a <name>.{} file",
                output.display(),
                bundle::EXTENSION
            ))
        })?;
    if !route::valid_name(stem) {
        return Err(usage(format!(
            "`{stem}` is the bundle's name and is not a name: lowercase letters, digits, - and _, starting with a letter or digit"
        )));
    }
    let dirs = route::dirs(&g.project_dir()?, Some(&g.paths()?.config));
    let found = route::list(&dirs);
    let mut flows: Vec<(String, String)> = Vec::new();
    let mut named: Vec<busfactory_core::DriverName> = Vec::new();
    for name in names {
        if flows.iter().any(|(n, _)| n == name) {
            continue;
        }
        let f = found.iter().find(|f| f.name == *name).ok_or_else(|| {
            usage(format!(
                "no route named {name} (busfactory route list)"
            ))
        })?;
        let (Ok(w), Some(text)) = (&f.parsed, &f.text) else {
            let why = f
                .parsed
                .as_ref()
                .err()
                .map(ToString::to_string)
                .unwrap_or_default();
            return Err(usage(format!("{name} does not parse: {why}")));
        };
        named.extend(
            w.stops
                .iter()
                .map(|s| s.driver.clone())
                .filter(|a| !named.contains(a))
                .collect::<Vec<_>>(),
        );
        flows.push((name.clone(), text.clone()));
    }
    let mut drivers: Vec<(String, String)> = Vec::new();
    if with_drivers {
        let found = crate::driver_cmd::Env::load(g)?.discover(g)?;
        for a in &named {
            let Some(def) = found.drivers.get(a) else {
                continue;
            };
            if let (Scope::Project | Scope::User, Some(path)) =
                (&def.source.scope, &def.source.path)
            {
                let text = std::fs::read_to_string(path)
                    .map_err(|e| usage(format!("{}: {e}", path.display())))?;
                drivers.push((a.to_string(), text));
            }
        }
    }
    let bytes = bundle::pack(stem, description, &flows, &drivers, None, redactor)
        .map_err(|e| usage(e.to_string()))?;
    match std::fs::symlink_metadata(output) {
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
        Err(e) => return Err(usage(format!("{}: {e}", output.display()))),
        Ok(md) if md.file_type().is_symlink() || !md.is_file() => {
            return Err(usage(format!(
                "{} is not a plain file, refusing to write through it",
                output.display()
            )))
        }
        Ok(_) if !force => {
            return Err(usage(format!(
                "{} exists, pack again with --force to replace it",
                output.display()
            )))
        }
        Ok(_) => {}
    }
    busfactory_core::persist::fs::write_atomic(output, &bytes)
        .map_err(|e| usage(format!("{}: {e}", output.display())))?;
    if g.json {
        println!(
            "{}",
            json!({"path": output, "name": stem, "routes": names_of(&flows), "drivers": names_of(&drivers)})
        );
    } else {
        println!(
            "wrote {} ({} route(s), {} driver(s))",
            output.display(),
            flows.len(),
            drivers.len()
        );
    }
    Ok(0)
}

fn names_of(list: &[(String, String)]) -> Vec<&str> {
    list.iter().map(|(n, _)| n.as_str()).collect()
}

/// `route install <file>.busfactory [--user] [--force] [--allow gates]`: the bundle's routes (and
/// drivers) as loose files in the project's `.busfactory/` or the user's config directory, through the
/// same checks as `route_create`. A gate (or a driver's hooks) needs `--allow gates`: that is
/// how a bundled gate gets trusted.
pub fn route_install(
    g: &Global,
    file: &std::path::Path,
    user: bool,
    force: bool,
    allow_gates: bool,
    redactor: &Redactor,
) -> Result<u8, BusfactoryError> {
    use busfactory_core::route::bundle::{self, Install};
    let usage = |m: String| BusfactoryError::Usage(format!("route install: {m}"));
    let md = std::fs::metadata(file).map_err(|e| usage(format!("{}: {e}", file.display())))?;
    if !md.is_file() || md.len() > bundle::MAX_BUNDLE_BYTES as u64 {
        return Err(usage(format!(
            "{} is not a bundle file of at most {} bytes",
            file.display(),
            bundle::MAX_BUNDLE_BYTES
        )));
    }
    let bytes = std::fs::read(file).map_err(|e| usage(format!("{}: {e}", file.display())))?;
    let paths = g.paths()?;
    // The user's config directory may itself be a link (a dotfiles checkout), which is theirs
    // to make, so it is resolved here; under it, and for the project's `.busfactory`, install refuses
    // any symlink.
    let base = if user {
        std::fs::canonicalize(&paths.config).unwrap_or_else(|_| paths.config.clone())
    } else {
        project_dir(&g.project_dir()?)
    };
    let roster: Vec<_> = crate::driver_cmd::Env::load(g)?
        .discover(g)?
        .drivers
        .into_keys()
        .collect();
    let to = Install {
        routes_dir: base.join("routes"),
        drivers_dir: base.join("drivers"),
        roster: &roster,
        force,
        allow_gates,
    };
    let wrote = bundle::install(&bytes, &to, redactor).map_err(|e| usage(e.to_string()))?;
    let builtins = busfactory_core::agent::builtin::names();
    for p in wrote.iter().filter(|p| p.starts_with(&to.drivers_dir)) {
        let name = p
            .file_stem()
            .map(|s| s.to_string_lossy())
            .unwrap_or_default();
        if builtins.iter().any(|b| b.as_str() == name) {
            eprintln!(
                "busfactory: warning: {} replaces the built-in {name} for every session that reads this directory",
                p.display()
            );
        }
    }
    if g.json {
        println!("{}", json!({ "wrote": wrote }));
    } else {
        for p in &wrote {
            println!("wrote {}", p.display());
        }
    }
    Ok(0)
}
