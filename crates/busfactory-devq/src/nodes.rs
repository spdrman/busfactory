use std::path::Path;

use busfactory_devq_core::error::{DevqError, ErrorCode};
use busfactory_devq_core::pool_watch::without_expected;

pub fn remove_from_config(config: &Path, name: &str) -> Result<bool, DevqError> {
    let Ok(before) = std::fs::read_to_string(config) else {
        return Ok(false);
    };
    let after = without_expected(&before, name)?;
    if after == before {
        return Ok(false);
    }
    std::fs::write(config, after)
        .map_err(|e| DevqError::new(ErrorCode::Internal, format!("cannot write {}: {e}", config.display())))?;
    Ok(true)
}
