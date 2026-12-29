use std::path::Path;

use busfactory_rigyard_journal::schema::{Digest, Toolchain};

use crate::Result;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Facts {
    pub input: Digest,
    pub commit: String,
    pub clean: bool,
    pub policy: Digest,
    pub steps: Vec<String>,
    pub toolchain: Toolchain,
}

pub fn required_steps(
    _config: &str,
    _main_config: Option<&str>,
    _part: &str,
) -> Result<Vec<String>> {
    todo!()
}

pub fn gate_policy(_config: &str, _main_config: Option<&str>) -> Result<Digest> {
    todo!()
}

pub fn toolchain_here() -> Toolchain {
    todo!()
}

pub fn read(_root: &Path, _part: &str, _toolchain: Toolchain) -> Result<Facts> {
    todo!()
}
