use std::path::Path;

use crate::config::DevqConfig;

pub fn warning(config: &DevqConfig, image: &str, root: &Path) -> Option<String> {
    let _ = (config, image, root);
    None
}
