#[test]
fn the_docs_list_and_the_forms_list_of_what_is_not_frozen_are_the_same_818j() {
    let docs =
        std::fs::read_to_string(concat!(env!("CARGO_MANIFEST_DIR"), "/../../docs/MCP.md")).unwrap();
    let mut lines = docs
        .lines()
        .skip_while(|l| !l.starts_with("* What a run uses that is not frozen"));
    lines.next().expect("the not-frozen bullet");
    let mut listed: Vec<&str> = lines
        .take_while(|l| l.starts_with("  * "))
        .filter_map(|l| l.strip_prefix("  * ")?.split(": ").next())
        .collect();
    let mut forms: Vec<&str> = busfactory_mcp::NOT_FROZEN.to_vec();
    listed.sort_unstable();
    forms.sort_unstable();
    assert_eq!(listed, forms);
}
