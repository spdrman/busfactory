use busfactory_devq_core::defaults::Reserve;
use busfactory_devq_core::probe::{HostShell, HostSpec};

use crate::bootstrap::StepFailure;

pub struct JoinSpec {
    pub manager: HostSpec,
    pub manager_address: String,
    pub node: HostSpec,
    pub hostname: String,
    pub reserve: Reserve,
    pub label: String,
    pub helper_image: String,
    pub wait_tries: u32,
    pub wait_delay_ms: u64,
}

pub async fn join(_shell: &dyn HostShell, _spec: &JoinSpec) -> Result<Vec<String>, StepFailure> {
    unimplemented!()
}
