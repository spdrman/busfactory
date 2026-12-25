use std::fs;
use std::path::Path;

fn doc(path: &str) -> String {
    fs::read_to_string(
        Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../..")
            .join(path),
    )
    .unwrap()
}

fn pasteable(text: &str) -> String {
    text.lines()
        .filter(|l| l.starts_with("> "))
        .collect::<Vec<_>>()
        .join("\n")
}

#[test]
fn drivers_doc_tells_a_driver_to_register_from_the_shell() {
    let text = doc("docs/depot/DRIVERS.md");
    for needle in [
        "busfactory depot run --register",
        "submit --register",
        "no live session",
        "--register=optional",
        "`registered`",
        "exits 210 (no live session), 211 (another client controls it) or 212 (it refused the connection)",
    ] {
        assert!(text.contains(needle), "DRIVERS.md lacks {needle}");
    }
    assert!(
        text.contains("Don't run the command locally"),
        "DRIVERS.md must forbid a local run"
    );
}

#[test]
fn routing_doc_covers_register() {
    let text = doc("docs/depot/ROUTING.md");
    assert!(text.contains("--register"));
    assert!(text.contains("no live session"));
}

#[test]
fn both_docs_carry_a_pasteable_block_that_registers() {
    for path in ["docs/depot/DRIVERS.md", "docs/depot/ROUTING.md"] {
        let block = pasteable(&doc(path));
        assert!(
            block.contains("--register"),
            "{path}: pasteable block lacks --register"
        );
        assert!(
            block.contains("no live session"),
            "{path}: pasteable block lacks the stop rule"
        );
        assert!(
            block.contains("--json"),
            "{path}: pasteable block lacks --json"
        );
    }
}

#[test]
fn mcp_doc_says_both_routes_reach_one_pool_and_one_table() {
    let text = doc("docs/MCP.md");
    assert!(text.contains("shell route"), "MCP.md lacks the shell route");
    assert!(text.contains("same fleet and the same table"));
    assert!(text.contains("--register"));
}
