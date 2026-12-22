use busfactory_devq_core::probe::{HostReport, HostShell, HostSpec};
use busfactory_devq_core::{Arch, DevqError};

use crate::bootstrap::StepFailure;

pub struct BuildTarget {
    pub alias: String,
    pub arch: Arch,
    pub dockerfile: String,
    pub repository: String,
    pub tag: String,
    pub base: Option<String>,
    pub builder: HostSpec,
    pub benchmark_host: bool,
}

pub struct BuildRequest {
    pub root: String,
    pub registry: String,
    pub queue: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Built {
    pub alias: String,
    pub arch: Arch,
    pub reference: String,
}

pub fn choose_builder(
    _candidates: &[(HostSpec, HostReport)],
    _benchmark_hosts: &[String],
    _arch: Arch,
) -> Option<(HostSpec, bool)> {
    unimplemented!()
}

pub async fn build_and_push(
    _shell: &dyn HostShell,
    _request: &BuildRequest,
    _target: &BuildTarget,
) -> Result<Built, StepFailure> {
    unimplemented!()
}

pub fn with_images(_config: &str, _built: &[Built]) -> Result<String, DevqError> {
    unimplemented!()
}
