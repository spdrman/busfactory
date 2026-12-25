use std::ffi::OsString;
use std::path::PathBuf;
use std::sync::Arc;

use busfactory_core::live::{CliError, CliEvent, CliHost, CliLaunch, LiveCli};
use tokio::sync::mpsc;

pub const HELPER_MARKER: &str = "--busfactory-internal-pty";
pub const HOOK_MARKER: &str = "--busfactory-internal-hook";

pub fn run_helper(_args: Vec<OsString>) -> u8 {
    2
}

pub fn run_hook(_args: Vec<OsString>) -> u8 {
    2
}

pub struct PtyHost {
    helper: PathBuf,
    dir: PathBuf,
}

impl PtyHost {
    pub fn new(helper: PathBuf, dir: PathBuf) -> Self {
        Self { helper, dir }
    }
}

#[async_trait::async_trait]
impl CliHost for PtyHost {
    async fn start(
        &self,
        _launch: CliLaunch,
        _events: mpsc::Sender<CliEvent>,
    ) -> Result<Arc<dyn LiveCli>, CliError> {
        let _ = (&self.helper, &self.dir);
        Err(CliError::Refused("the pty host is not built yet".to_owned()))
    }
}
