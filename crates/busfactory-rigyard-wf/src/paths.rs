use std::path::PathBuf;

pub fn state_dir() -> PathBuf {
    PathBuf::from("/nonexistent")
}

pub fn config_home() -> PathBuf {
    PathBuf::from("/nonexistent")
}
