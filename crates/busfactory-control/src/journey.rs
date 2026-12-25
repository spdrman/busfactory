use std::io;
use std::path::{Path, PathBuf};
use std::time::Duration;

use busfactory_core::live::{Asked, LiveCap};
use serde_json::Value;
use tokio::sync::mpsc;
use uuid::Uuid;

#[derive(Debug)]
pub struct JourneyLink {
    mcp: PathBuf,
}

impl JourneyLink {
    pub fn open(
        _dir: &Path,
        _cli: Uuid,
        _caps: &[LiveCap],
        _asked: mpsc::Sender<Asked>,
    ) -> io::Result<Self> {
        Err(io::Error::from(io::ErrorKind::Unsupported))
    }

    pub fn mcp_config(&self) -> &Path {
        &self.mcp
    }

    pub fn link_file(&self) -> &Path {
        &self.mcp
    }

    pub fn socket(&self) -> PathBuf {
        self.mcp.clone()
    }

    pub fn token_file(&self) -> PathBuf {
        self.mcp.clone()
    }

    pub fn bind(&self, _pid: u32) {}

    pub fn gate_wait(&self, _wait: Duration) {}
}

pub struct JourneyClient {
    link: PathBuf,
}

impl JourneyClient {
    pub fn new(link: PathBuf) -> Self {
        Self { link }
    }
}

impl busfactory_mcp::JourneyAsk for JourneyClient {
    fn ask(&self, _ask: Value) -> Result<Value, String> {
        Err(format!("not built: {}", self.link.display()))
    }
}

pub struct Operator {
    socket: PathBuf,
}

impl Operator {
    pub fn open(
        _dir: &Path,
        _journey: Uuid,
        _route: &str,
        _stop: mpsc::Sender<Uuid>,
    ) -> io::Result<Self> {
        Err(io::Error::from(io::ErrorKind::Unsupported))
    }

    pub fn socket(&self) -> PathBuf {
        self.socket.clone()
    }

    pub fn token_file(&self) -> PathBuf {
        self.socket.clone()
    }

    pub fn going(_dir: &Path) -> Vec<(Uuid, String)> {
        Vec::new()
    }

    pub fn stop(_dir: &Path, _journey: Uuid) -> io::Result<()> {
        Ok(())
    }
}
