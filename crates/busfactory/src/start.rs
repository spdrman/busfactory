use std::path::{Path, PathBuf};

use busfactory_core::config::{self, Config, Loaded};
use busfactory_core::driver::discover::{discover, Discovered};
use busfactory_core::driver::roster;
use busfactory_core::persist::fs::read_regular;
use busfactory_core::persist::paths::{project_dir, Paths};
use busfactory_core::route::{self, Found, Route, RouteError};
use busfactory_core::{BusfactoryError, DriverDef};
use indexmap::IndexMap;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use uuid::Uuid;

use crate::cli::{Global, RunArgs};

pub(crate) const SCRIPT_MAX_BYTES: u64 = 1024 * 1024;

pub(crate) struct Saved {
    pub(crate) id: Uuid,
    pub(crate) plan: Value,
}

pub(crate) struct Start {
    pub(crate) loaded: Loaded,
    pub(crate) config_file: PathBuf,
    pub(crate) settings_file: PathBuf,
    pub(crate) drivers: Discovered,
    pub(crate) routes: Vec<Found>,
    pub(crate) saved: Option<Saved>,
    pub(crate) script: Option<String>,
}

#[derive(Serialize, Deserialize)]
struct RouteWire {
    name: String,
    scope: String,
    path: PathBuf,
    bundle: Option<String>,
    text: Option<String>,
    error: Option<RouteError>,
}

#[derive(Serialize, Deserialize)]
struct Wire {
    config_file: PathBuf,
    settings_file: PathBuf,
    user_text: Option<String>,
    project_text: Option<String>,
    drivers: Vec<DriverDef>,
    warnings: Vec<String>,
    routes: Vec<RouteWire>,
    script: Option<String>,
}

pub(crate) fn pause_after_compare() {
    #[cfg(debug_assertions)]
    if let Some(dir) = std::env::var_os("BUSFACTORY_PAUSE_AFTER_COMPARE") {
        use std::io::Write;
        let dir = PathBuf::from(dir);
        let said = std::fs::OpenOptions::new()
            .write(true)
            .open(dir.join("compared"));
        if let Ok(mut said) = said {
            let _ = said.write_all(b"x");
        }
        let _ = std::fs::read(dir.join("go"));
    }
}

pub(crate) fn read_script(path: &Path) -> Result<String, BusfactoryError> {
    let bad = |why: String| BusfactoryError::Usage(format!("{}: {why}", path.display()));
    let bytes = read_regular(path, SCRIPT_MAX_BYTES).map_err(|e| match e {
        busfactory_core::persist::fs::ReadError::Io(io) => BusfactoryError::Io(io),
        other => bad(other.to_string()),
    })?;
    String::from_utf8(bytes).map_err(|_| bad("not UTF-8 text".to_owned()))
}

fn discover_in(
    inline: Option<&str>,
    cwd: &Path,
    paths: &Paths,
    config: &Config,
) -> Result<Discovered, BusfactoryError> {
    let dirs = |listed: &[String]| -> Vec<PathBuf> { listed.iter().map(|d| cwd.join(d)).collect() };
    discover(
        inline,
        cwd,
        Some(&paths.config.join("drivers")),
        &dirs(&config.drivers.extra_dirs),
        &dirs(&config.drivers.trusted_dirs),
    )
    .map_err(|e| BusfactoryError::Usage(e.to_string()))
}

impl Start {
    pub(crate) fn load(g: &Global, args: &mut RunArgs) -> Result<Self, BusfactoryError> {
        if let Some(file) = &g.frozen {
            return Self::from_hand_over(file);
        }
        let (cwd, paths) = (g.project_dir()?, g.paths()?);
        let config_file = paths.config_file();
        let settings_file = project_dir(&cwd).join("settings.toml");
        let loaded = config::load(&config_file, Some(&settings_file))?;
        let drivers = discover_in(g.drivers.as_deref(), &cwd, &paths, &loaded.config)?;
        let routes = route::list(&route::dirs(&cwd, Some(&paths.config)));
        let saved = match args.carry_on {
            Some(id) => {
                let root = paths.state.join("route-runs");
                let (name, input, plan) =
                    route::host::saved_with_plan(&root, id).map_err(BusfactoryError::Usage)?;
                args.route = Some(name);
                args.prompt = Some(input);
                Some(Saved { id, plan })
            }
            None => None,
        };
        let script = args.script.as_deref().map(read_script).transpose()?;
        Ok(Self {
            loaded,
            config_file,
            settings_file,
            drivers,
            routes,
            saved,
            script,
        })
    }

    pub(crate) fn load_for_eval(g: &Global) -> Result<Self, BusfactoryError> {
        Self::load(g, &mut RunArgs::default())
    }

    fn config_text(&self, path: &Path) -> Option<String> {
        let found = self.loaded.texts.iter().find(|(p, _)| p == path);
        found.map(|(_, text)| text.clone())
    }

    pub(crate) fn hand_over(&self, script: Option<String>) -> Result<String, BusfactoryError> {
        let wire = Wire {
            config_file: self.config_file.clone(),
            settings_file: self.settings_file.clone(),
            user_text: self.config_text(&self.config_file),
            project_text: self.config_text(&self.settings_file),
            drivers: self.drivers.drivers.values().cloned().collect(),
            warnings: self.drivers.warnings.clone(),
            routes: self
                .routes
                .iter()
                .map(|f| RouteWire {
                    name: f.name.clone(),
                    scope: f.scope.to_owned(),
                    path: f.path.clone(),
                    bundle: f.bundle.clone(),
                    text: f.text.clone(),
                    error: f.parsed.as_ref().err().cloned(),
                })
                .collect(),
            script,
        };
        serde_json::to_string(&wire).map_err(|e| std::io::Error::other(e).into())
    }

    fn from_hand_over(file: &Path) -> Result<Self, BusfactoryError> {
        let bytes = std::fs::read(file)?;
        let _ = std::fs::remove_file(file);
        let wire: Wire = serde_json::from_slice(&bytes)
            .map_err(|e| BusfactoryError::Usage(format!("{}: {e}", file.display())))?;
        let loaded = config::load_texts(
            &wire.config_file,
            wire.user_text,
            Some(&wire.settings_file),
            wire.project_text,
        )?;
        let drivers: IndexMap<_, _> = wire
            .drivers
            .into_iter()
            .map(|d| (d.name.clone(), d))
            .collect();
        let roster = roster::text(drivers.values());
        let routes = wire
            .routes
            .into_iter()
            .map(|w| {
                let scope = if w.scope == "project" {
                    "project"
                } else {
                    "user"
                };
                let parsed = match (w.error, &w.text) {
                    (Some(e), _) => Err(e),
                    (None, Some(text)) => Route::parse(&w.name, text),
                    (None, None) => Err(RouteError::File("no text".to_owned())),
                };
                Found {
                    name: w.name,
                    scope,
                    path: w.path,
                    bundle: w.bundle,
                    text: w.text,
                    parsed,
                }
            })
            .collect();
        Ok(Self {
            loaded,
            config_file: wire.config_file,
            settings_file: wire.settings_file,
            drivers: Discovered {
                drivers,
                warnings: wire.warnings,
                roster,
            },
            routes,
            saved: None,
            script: wire.script,
        })
    }
}
