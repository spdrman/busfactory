use std::path::Path;

fn walk(dir: &Path, needle: &[u8], hits: &mut Vec<String>) {
    for entry in std::fs::read_dir(dir).unwrap().flatten() {
        let path = entry.path();
        let name = entry.file_name().to_string_lossy().to_lowercase();
        if matches!(name.as_str(), "target" | ".git" | "node_modules" | "dist") {
            continue;
        }
        if name.contains(std::str::from_utf8(needle).unwrap()) {
            hits.push(path.display().to_string());
        }
        let kind = entry.file_type().unwrap();
        if kind.is_dir() {
            walk(&path, needle, hits);
        } else if kind.is_file() {
            let bytes = std::fs::read(&path)
                .unwrap_or_default()
                .to_ascii_lowercase();
            if bytes.windows(needle.len()).any(|w| w == needle) {
                hits.push(path.display().to_string());
            }
        }
    }
}

#[test]
fn no_file_or_path_carries_the_old_queue_name() {
    let needle = ["de", "vq"].concat();
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    let mut hits = Vec::new();
    walk(&root, needle.as_bytes(), &mut hits);
    assert!(hits.is_empty(), "the old name is still in: {hits:#?}");
}
