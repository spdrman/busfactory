use std::path::Path;

const CRATES: [&str; 4] = [
    "busfactory-core",
    "busfactory-mcp",
    "busfactory-depot",
    "busfactory-depot-core",
];
const FORBIDDEN: [&str; 6] = [
    "std::process::Command::spawn",
    "std::process::Command::status",
    "std::process::Command::output",
    "tokio::process::Command::spawn",
    "tokio::process::Command::status",
    "tokio::process::Command::output",
];

#[test]
fn every_crate_the_mcp_server_reaches_forbids_a_bare_spawn_and_the_core_has_the_one_helper_818b() {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("..");
    for krate in CRATES {
        let conf = std::fs::read_to_string(root.join(krate).join("clippy.toml"))
            .unwrap_or_else(|_| panic!("{krate} has no clippy.toml"));
        for method in FORBIDDEN {
            assert!(
                conf.contains(method),
                "{krate}: clippy.toml does not disallow {method}"
            );
        }
    }
    let helper = std::fs::read_to_string(root.join("busfactory-core/src/process.rs"))
        .expect("busfactory-core/src/process.rs is the one place a child is started");
    for needle in ["Stdio::null()", "fn run_spawn"] {
        assert!(helper.contains(needle), "{needle}");
    }
}
