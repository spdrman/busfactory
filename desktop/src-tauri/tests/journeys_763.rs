use std::fs;
use std::path::Path;

use busfactory_core::persist::paths::Paths;

fn repository_file(path: &str) -> String {
    fs::read_to_string(
        Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../..")
            .join(path),
    )
    .unwrap()
}

#[test]
fn the_app_reads_journeys_where_every_writer_and_reader_keeps_them_763() {
    let paths = Paths {
        config: "/config".into(),
        data: "/data".into(),
        state: "/state".into(),
        cache: "/cache".into(),
        config_override: None,
    };
    let dirs = busfactory_desktop_lib::dirs(&paths, "/project".into());
    let folder = dirs.runs.strip_prefix(&paths.state).unwrap();
    for (file, before_the_name) in [
        (
            "crates/busfactory/src/startup.rs",
            "root: paths.state.join(\"",
        ),
        (
            "crates/busfactory/src/main.rs",
            "cli.global.paths()?.state.join(\"",
        ),
        (
            "crates/busfactory/src/tui.rs",
            "journals: Some(paths.state.join(\"",
        ),
        (
            "crates/busfactory-mcp/src/lib.rs",
            "journals: paths.state.join(\"",
        ),
    ] {
        let source = repository_file(file);
        let name = source
            .split(before_the_name)
            .nth(1)
            .unwrap_or_else(|| panic!("{file} no longer says where journeys are kept"))
            .split('"')
            .next()
            .unwrap();
        assert_eq!(folder, Path::new(name), "{file}");
    }
}
