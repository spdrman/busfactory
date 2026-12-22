use busfactory_devq_core::probe::{Daemon, HostSpec, Runtime};
use busfactory_devq_core::DevqError;

use crate::bootstrap::Step;

pub struct Node {
    pub host: HostSpec,
    pub daemon: Daemon,
    pub runtime: Runtime,
}

pub struct Trust {
    pub registry: String,
    pub ca_pem: String,
    pub verify_ref: String,
}

pub fn plan(_trust: &Trust, _node: &Node) -> Result<Vec<Step>, DevqError> {
    unimplemented!()
}
