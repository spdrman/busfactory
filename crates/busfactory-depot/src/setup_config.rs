use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

use busfactory_depot_core::client::DepotClient;
use busfactory_depot_core::config::DepotConfig;
use busfactory_depot_core::defaults::{FleetDefaults, SHIPPED};
use busfactory_depot_core::error::DepotError;
use busfactory_depot_core::probe::{HostReport, HostShell, HostSpec};
use serde::Deserialize;
use serde_json::Value;

use crate::connect::{ClientSetup, Files};
use crate::executor::{ClientCheck, FleetExecutor};
use crate::setup::FleetSetup;

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SetupSettings {
    pub address: String,
    pub coordinator_image: String,
    pub build_root: String,
    #[serde(default = "registry_image")]
    pub registry_image: String,
    #[serde(default)]
    pub public_name: Option<String>,
    #[serde(default = "scratch")]
    pub scratch: String,
    #[serde(default)]
    pub queue: Option<String>,
    #[serde(default = "helper_image")]
    pub helper_image: String,
    #[serde(default)]
    pub guard_image: Option<String>,
    #[serde(default)]
    pub guard_images: std::collections::BTreeMap<String, String>,
    #[serde(default = "hook_path")]
    pub hook_path: String,
    #[serde(default)]
    pub verify_ref: Option<String>,
    #[serde(default)]
    pub material_dir: Option<PathBuf>,
    #[serde(default)]
    pub busfactory_config: Option<PathBuf>,
}

fn registry_image() -> String {
    "registry:3".into()
}

fn scratch() -> String {
    "/srv/depot".into()
}

fn helper_image() -> String {
    "alpine:3.20".into()
}

fn hook_path() -> String {
    "/root/.busfactory/depot-bench-hook.sh".into()
}

impl SetupSettings {
    pub fn parse(text: &str) -> Result<Self, String> {
        let settings: Self = toml::from_str(text).map_err(|e| e.message().to_owned())?;
        for (arch, image) in &settings.guard_images {
            arch.parse::<busfactory_depot_core::bus::Arch>()
                .map_err(|e| format!("guard_images.{arch}: {e}"))?;
            if !crate::guard::digest_pinned(image) {
                return Err(format!("guard_images.{arch} must be pinned by digest (name@sha256:<64 hex>), the way a runner image is approved"));
            }
        }
        Ok(settings)
    }
}

pub type Connect =
    Arc<dyn Fn(&DepotConfig) -> Result<Arc<dyn DepotClient>, DepotError> + Send + Sync>;

pub struct ConfiguredSetup {
    settings: SetupSettings,
    depot: DepotConfig,
    depot_path: PathBuf,
    shell: Arc<dyn HostShell>,
    connect: Connect,
}

fn default_busfactory_config() -> Result<PathBuf, String> {
    let var = |name: &str| {
        std::env::var_os(name)
            .filter(|v| !v.is_empty())
            .map(PathBuf::from)
    };
    var("XDG_CONFIG_HOME")
        .or_else(|| var("HOME").map(|h| h.join(".config")))
        .map(|dir| dir.join("busfactory/config.toml"))
        .ok_or_else(|| "set busfactory_config in setup.toml: there is no home directory to find busfactory's config in".to_owned())
}

impl ConfiguredSetup {
    pub fn from_files(
        depot_path: &Path,
        depot: DepotConfig,
        shell: Arc<dyn HostShell>,
        connect: Connect,
    ) -> Result<Self, String> {
        let dir = depot_path.parent().unwrap_or(Path::new("."));
        let path = dir.join("setup.toml");
        let text = std::fs::read_to_string(&path).map_err(|e| {
            format!(
                "depot-setup needs {} (address, coordinator_image and build_root of the fleet to set up): {e}",
                path.display()
            )
        })?;
        let settings =
            SetupSettings::parse(&text).map_err(|e| format!("{}: {e}", path.display()))?;
        Ok(Self {
            settings,
            depot,
            depot_path: depot_path.to_path_buf(),
            shell,
            connect,
        })
    }

    fn fleet_setup(&self, reports: &[HostReport]) -> Result<FleetSetup, String> {
        let settings = &self.settings;
        let defaults = FleetDefaults::layered(SHIPPED, None, None).map_err(|e| e.message)?;
        let material = settings.material_dir.clone().unwrap_or_else(|| {
            self.depot_path
                .parent()
                .unwrap_or(Path::new("."))
                .join("setup-material")
        });
        let client = || ClientSetup {
            url: format!("https://{}:8787", settings.address),
            token_file: material.join("token"),
            ca_file: Some(material.join("ca.crt")),
        };
        let busfactory = match &settings.busfactory_config {
            Some(path) => path.clone(),
            None => default_busfactory_config()?,
        };
        let files = || Files {
            depot: self.depot_path.clone(),
            busfactory: busfactory.clone(),
        };
        let connect = self.connect.clone();
        let check = Arc::new(ClientCheck {
            config: self.depot_path.clone(),
            images: defaults.images.clone(),
            connect: Box::new(move |config| connect(config)),
        });
        let hosts = reports
            .iter()
            .map(|r| {
                let spec = r.spec.clone().unwrap_or_else(|| HostSpec {
                    name: r.name.clone(),
                    ssh: Some(r.name.clone()),
                    address: None,
                });
                (spec, r.clone())
            })
            .collect();
        let executor = FleetExecutor {
            shell: self.shell.clone(),
            hosts,
            defaults: defaults.clone(),
            fleet: self.depot.fleet.name.clone(),
            address: settings.address.clone(),
            public_name: settings
                .public_name
                .clone()
                .unwrap_or_else(|| settings.address.clone()),
            material_dir: material.clone(),
            scratch: settings.scratch.clone(),
            coordinator_image: settings.coordinator_image.clone(),
            registry_image: settings.registry_image.clone(),
            registry: format!("{}:5000", settings.address),
            verify_ref: settings.verify_ref.clone(),
            build_root: settings.build_root.clone(),
            queue: settings.queue.clone(),
            node_label: self.depot.fleet.node_label.clone(),
            helper_image: settings.helper_image.clone(),
            guard_image: settings.guard_image.clone(),
            guard_images: settings.guard_images.clone(),
            hook_path: settings.hook_path.clone(),
            files: files(),
            client: client(),
            check: check.clone(),
            built: Mutex::default(),
            secrets: Mutex::default(),
        };
        Ok(FleetSetup {
            defaults,
            executor: Arc::new(executor),
            check,
            state: material.join("setup-state.json"),
            files: files(),
            client: client(),
        })
    }
}

fn refused(why: String) -> Value {
    serde_json::json!({ "ready": false, "applied": false, "ok": false, "why": why })
}

#[async_trait::async_trait]
impl busfactory_mcp::Setup for ConfiguredSetup {
    fn plan(&self, reports: &[HostReport]) -> Value {
        match self.fleet_setup(reports) {
            Ok(setup) => busfactory_mcp::Setup::plan(&setup, reports),
            Err(why) => refused(why),
        }
    }

    async fn apply(&self, reports: &[HostReport]) -> Value {
        match self.fleet_setup(reports) {
            Ok(setup) => busfactory_mcp::Setup::apply(&setup, reports).await,
            Err(why) => refused(why),
        }
    }

    async fn verify(&self) -> Value {
        match self.fleet_setup(&[]) {
            Ok(setup) => busfactory_mcp::Setup::verify(&setup).await,
            Err(why) => refused(why),
        }
    }
}
