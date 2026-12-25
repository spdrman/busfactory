//! `busfactory timetable print` (#391, H1.4): renders each `[[timetable]]` of the config as a crontab
//! line, a launchd plist and a systemd service with its timer. It prints and installs nothing, and
//! never starts a run: the scheduler is the user's.

use std::path::PathBuf;

use busfactory_core::config::{self, crontab, env, launchd, systemd, Timetable};
use busfactory_core::persist::paths::project_dir;
use busfactory_core::BusfactoryError;
use serde_json::json;

use crate::cli::{Global, TimetableCmd};

pub fn timetable(cmd: &TimetableCmd, g: &Global) -> Result<u8, BusfactoryError> {
    let TimetableCmd::Print { name, bin } = cmd;
    let paths = g.paths()?;
    let project = project_dir(&g.project_dir()?).join("settings.toml");
    let loaded = config::load(&paths.config_file(), Some(&project))?;
    for w in &loaded.warnings {
        eprintln!("busfactory: warning: {w}");
    }
    let bin: PathBuf = match bin {
        Some(b) => b.clone(),
        None => std::env::current_exe()?,
    };
    if !bin.is_absolute() {
        return Err(BusfactoryError::Usage(format!(
            "--bin {}: a scheduler needs an absolute path",
            bin.display()
        )));
    }
    let bin = bin.to_string_lossy();
    let picked: Vec<&Timetable> = loaded
        .config
        .timetables
        .iter()
        .filter(|s| name.as_ref().is_none_or(|n| *n == s.name))
        .collect();
    if let (Some(n), true) = (name, picked.is_empty()) {
        return Err(BusfactoryError::Usage(format!(
            "no [[timetable]] named {n}"
        )));
    }
    if picked.is_empty() {
        eprintln!("busfactory: no [[timetable]] in the config (docs/MCP.md, \"Scheduled runs\")");
        return Ok(0);
    }
    let mut rows = Vec::new();
    let mut text = Vec::new();
    for s in picked {
        let cron = s.cron_fields().map_err(BusfactoryError::Usage)?;
        let argv = config::argv(s, &bin);
        let (crontab, plist, (service, timer)) = (
            crontab(s, &argv),
            launchd(s, &argv, &cron),
            systemd(s, &argv, &cron),
        );
        text.push(format!(
            "==> crontab line <==\n{crontab}\n==> ~/Library/LaunchAgents/busfactory.{n}.plist <==\n{plist}\n==> ~/.config/systemd/user/busfactory-{n}.service <==\n{service}\n==> ~/.config/systemd/user/busfactory-{n}.timer <==\n{timer}",
            n = s.name
        ));
        rows.push(json!({
            "name": s.name,
            "argv": argv,
            "env": env(s),
            "crontab": crontab,
            "launchd": plist,
            "systemd": { "service": service, "timer": timer },
        }));
    }
    if g.json {
        println!(
            "{}",
            serde_json::to_string(&rows).map_err(std::io::Error::other)?
        );
    } else {
        print!("{}", text.join("\n"));
    }
    eprintln!("busfactory: timetable print only prints, nothing is installed");
    Ok(0)
}
