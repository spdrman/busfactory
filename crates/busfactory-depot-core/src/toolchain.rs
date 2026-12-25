use std::path::Path;

use crate::config::DepotConfig;

fn channel(root: &Path) -> Option<String> {
    if let Ok(text) = std::fs::read_to_string(root.join("rust-toolchain.toml")) {
        let table: toml::Table = text.parse().ok()?;
        return table
            .get("toolchain")?
            .get("channel")?
            .as_str()
            .map(str::to_string);
    }
    let plain = std::fs::read_to_string(root.join("rust-toolchain")).ok()?;
    match plain.parse::<toml::Table>() {
        Ok(table) => table
            .get("toolchain")?
            .get("channel")?
            .as_str()
            .map(str::to_string),
        Err(_) => Some(plain.lines().next()?.trim().to_string()).filter(|c| !c.is_empty()),
    }
}

pub fn warnings(
    config: &DepotConfig,
    request: &crate::PassengerRequest,
    root: &Path,
) -> Vec<String> {
    std::iter::once(request.image.as_str())
        .chain(request.alternatives.iter().map(|a| a.image.as_str()))
        .collect::<std::collections::BTreeSet<_>>()
        .into_iter()
        .filter_map(|image| warning(config, image, root))
        .collect()
}

pub fn warning(config: &DepotConfig, image: &str, root: &Path) -> Option<String> {
    let baked = &config.images.get(image)?.toolchains;
    if baked.is_empty() {
        return None;
    }
    let wanted = channel(root)?;
    let has = baked
        .iter()
        .any(|t| wanted == *t || wanted.starts_with(&format!("{t}.")));
    if has {
        return None;
    }
    Some(format!(
        "the source pins toolchain {wanted}, and image {image:?} only has {}; the passenger will download it first, or fail",
        baked.join(", ")
    ))
}
