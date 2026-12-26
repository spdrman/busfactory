#[test]
fn every_item_the_forms_call_not_frozen_is_in_the_docs_818j() {
    let docs =
        std::fs::read_to_string(concat!(env!("CARGO_MANIFEST_DIR"), "/../../docs/MCP.md")).unwrap();
    let missing: Vec<&str> = busfactory_mcp::NOT_FROZEN
        .iter()
        .copied()
        .filter(|item| !docs.contains(item))
        .collect();
    assert!(missing.is_empty(), "docs/MCP.md does not list: {missing:?}");
}
