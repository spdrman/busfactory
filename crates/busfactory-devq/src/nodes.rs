use std::path::{Path, PathBuf};

use busfactory_devq_core::config::DevqConfig;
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

pub fn record_removal(config: &DevqConfig, name: &str, dropped_from_expected: bool, now_ms: u64) -> Result<(), DevqError> {
    let db = crate::store::open(&config.server.state_dir.join("journal.sqlite"), &config.pool.name)?;
    crate::audit::record(
        &db,
        now_ms,
        &crate::audit::current_actor(),
        "node_remove",
        name,
        serde_json::json!({ "label_removed": true, "dropped_from_expected": dropped_from_expected }),
    )
}

fn removed_file(state_dir: &Path) -> PathBuf {
    state_dir.join("removed-nodes")
}

pub fn removed(state_dir: &Path) -> Vec<String> {
    std::fs::read_to_string(removed_file(state_dir))
        .map(|text| text.lines().map(str::to_owned).filter(|l| !l.is_empty()).collect())
        .unwrap_or_default()
}

pub fn set_removed(state_dir: &Path, name: &str, gone: bool) -> Result<(), DevqError> {
    let mut names = removed(state_dir);
    names.retain(|n| !n.eq_ignore_ascii_case(name));
    if gone {
        names.push(name.to_owned());
    }
    let io = |e: std::io::Error| DevqError::new(ErrorCode::Internal, format!("cannot write {}: {e}", state_dir.display()));
    std::fs::create_dir_all(state_dir).map_err(io)?;
    std::fs::write(removed_file(state_dir), names.join("\n")).map_err(io)
}
