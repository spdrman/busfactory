use busfactory_devq_core::probe::{HostShell, HostSpec};

use crate::bootstrap::StepFailure;

pub struct BenchSpec {
    pub manager: HostSpec,
    pub hostname: String,
    pub job: String,
    pub wait_tries: u32,
    pub wait_delay_ms: u64,
}

pub async fn pause(_shell: &dyn HostShell, _spec: &BenchSpec) -> Result<Vec<String>, StepFailure> {
    Err(StepFailure { step: "todo".into(), done: Vec::new(), why: "not built".into() })
}

pub async fn resume(_shell: &dyn HostShell, _spec: &BenchSpec) -> Result<Vec<String>, StepFailure> {
    Err(StepFailure { step: "todo".into(), done: Vec::new(), why: "not built".into() })
}

pub fn hook_script(_manager_ssh: &str, _hostname: &str) -> String {
    String::new()
}
