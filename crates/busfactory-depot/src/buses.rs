use std::path::{Path, PathBuf};

use busfactory_depot_core::error::{DepotError, ErrorCode};
use busfactory_depot_core::fleet_watch::without_expected;

pub fn remove_from_config(config: &Path, name: &str) -> Result<bool, DepotError> {
    let Ok(before) = std::fs::read_to_string(config) else {
        return Ok(false);
    };
    let after = without_expected(&before, name)?;
    if after == before {
        return Ok(false);
    }
    std::fs::write(config, after).map_err(|e| {
        DepotError::new(
            ErrorCode::Internal,
            format!("cannot write {}: {e}", config.display()),
        )
    })?;
    Ok(true)
}

fn removed_file(state_dir: &Path) -> PathBuf {
    state_dir.join("removed-buses")
}

pub fn removed(state_dir: &Path) -> Vec<String> {
    std::fs::read_to_string(removed_file(state_dir))
        .map(|text| {
            text.lines()
                .map(str::to_owned)
                .filter(|l| !l.is_empty())
                .collect()
        })
        .unwrap_or_default()
}
