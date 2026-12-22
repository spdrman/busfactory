use std::path::Path;

use busfactory_devq_core::error::DevqError;

pub fn remove_from_config(_config: &Path, _name: &str) -> Result<bool, DevqError> {
    Ok(false)
}
