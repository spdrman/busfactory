use std::path::Path;

use busfactory_devq_core::probe::{HostShell, HostSpec};
use busfactory_devq_core::DevqError;

pub struct Secret(pub String);

impl std::fmt::Debug for Secret {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "<secret>")
    }
}

#[derive(Debug)]
pub struct Step {
    pub name: String,
    pub command: String,
    pub input: Option<Secret>,
    pub expect: Option<String>,
}

#[derive(Debug)]
pub struct Material {
    pub ca_cert: String,
    pub server_cert: String,
    pub server_key: Secret,
    pub token: Secret,
}

pub struct Bootstrap {
    pub manager: HostSpec,
    pub name: String,
    pub address: String,
    pub scratch: String,
    pub pool: String,
    pub coordinator_image: String,
    pub registry_image: String,
}

#[derive(Debug, PartialEq, Eq)]
pub struct StepFailure {
    pub step: String,
    pub done: Vec<String>,
    pub why: String,
}

impl Material {
    pub fn ensure(_dir: &Path, _name: &str, _address: &str) -> Result<Self, DevqError> {
        unimplemented!()
    }

    pub fn tokens_json(&self, _principal: &str) -> Secret {
        unimplemented!()
    }
}

pub fn plan(_b: &Bootstrap, _m: &Material) -> Vec<Step> {
    unimplemented!()
}

pub async fn apply(
    _shell: &dyn HostShell,
    _host: &HostSpec,
    _steps: &[Step],
) -> Result<Vec<String>, StepFailure> {
    unimplemented!()
}
