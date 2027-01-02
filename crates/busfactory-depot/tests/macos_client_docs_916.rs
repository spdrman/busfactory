use std::path::PathBuf;

fn doc(path: &str) -> String {
    let root = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../..");
    std::fs::read_to_string(root.join(path)).unwrap_or_else(|e| panic!("{path}: {e}"))
}

fn section(text: &str, heading: &str) -> String {
    let start = text
        .find(heading)
        .unwrap_or_else(|| panic!("no section {heading:?}"));
    let rest = &text[start + heading.len()..];
    let end = rest.find("\n### ").unwrap_or(rest.len());
    rest[..end].to_string()
}

#[test]
fn the_deploy_guide_has_a_section_for_the_busfactory_client_on_macos() {
    let text = doc("docs/depot/DEPLOY.md");
    let body = section(&text, "### The macOS client of busfactory");
    assert!(body.contains("#916"));
    assert!(body.contains("Apple SDK"));
    assert!(body.contains("exception to the depot rule"));
}

#[test]
fn the_section_says_where_the_binary_comes_from_for_a_tagged_and_an_untagged_main() {
    let text = doc("docs/depot/DEPLOY.md");
    let body = section(&text, "### The macOS client of busfactory");
    assert!(body.contains(".github/workflows/release.yml"));
    assert!(body.contains("workflow_dispatch"));
    assert!(body.contains("busfactory-aarch64-apple-darwin"));
    assert!(body.contains("BUSFACTORY_VERSION"));
    assert!(body.contains("install.sh"));
}

#[test]
fn the_section_says_how_to_prove_the_mac_runs_the_build_that_was_deployed() {
    let text = doc("docs/depot/DEPLOY.md");
    let body = section(&text, "### The macOS client of busfactory");
    assert!(body.contains("codesign"));
    assert!(body.contains("busfactory version"));
    assert!(body.contains("commit"));
}

#[test]
fn the_section_names_what_retires_the_exception() {
    let text = doc("docs/depot/DEPLOY.md");
    let body = section(&text, "### The macOS client of busfactory");
    assert!(body.contains("#852"));
    assert!(body.contains("Offrig"));
}

#[test]
fn the_client_step_of_the_upgrade_order_points_a_mac_at_the_section() {
    let text = doc("docs/depot/DEPLOY.md");
    let body = section(&text, "### Before the first portable passenger");
    assert!(
        body.contains("The macOS client of busfactory"),
        "step 2 names no way to move a Mac: {body}"
    );
}

#[test]
fn the_rigyard_section_no_longer_calls_its_script_the_one_exception() {
    let text = doc("docs/depot/DEPLOY.md");
    let body = section(&text, "### The macOS client of Rigyard");
    assert!(!body.contains("The one exception to the depot rule"));
}

#[test]
fn the_release_workflow_still_builds_and_uploads_what_the_section_names() {
    let text = doc(".github/workflows/release.yml");
    assert!(text.contains("workflow_dispatch:"));
    assert!(text.contains("target: aarch64-apple-darwin"));
    assert!(text.contains("-p busfactory"));
    assert!(text.contains("name: busfactory-${{ matrix.target }}"));
    let guide = doc("docs/depot/DEPLOY.md");
    let body = section(&guide, "### The macOS client of busfactory");
    assert!(body.contains("busfactory-aarch64-apple-darwin"));
}

#[test]
fn the_section_says_the_exception_is_approved_by_the_owner() {
    let text = doc("docs/depot/DEPLOY.md");
    let body = section(&text, "### The macOS client of busfactory");
    assert!(body.contains("exception to the depot rule"));
    assert!(body.contains("owner-approved 2027-01-01"));
    assert!(!body.contains("does not name this exception yet"));
    assert!(!body.contains("The exception to the depot rule is"));
}

#[test]
fn the_section_says_where_install_sh_puts_the_binary_and_how_to_reach_the_brew_one() {
    let text = doc("docs/depot/DEPLOY.md");
    let body = section(&text, "### The macOS client of busfactory");
    assert!(body.contains(".local/bin"));
    assert!(body.contains("/opt/homebrew/bin"));
    assert!(body.contains("BUSFACTORY_INSTALL_DIR"));
    assert!(body.contains("brew upgrade busfactory"));
    assert!(!body.contains("replaces the one on the path"));
}

#[test]
fn the_section_says_install_sh_signs_only_when_the_signature_does_not_verify() {
    let text = doc("docs/depot/DEPLOY.md");
    let body = section(&text, "### The macOS client of busfactory");
    assert!(body.contains("codesign --verify"));
    assert!(!body.contains("re-signs the binary ad hoc"));
}

#[test]
fn the_section_quotes_the_matrix_build_with_its_target() {
    let text = doc("docs/depot/DEPLOY.md");
    let body = section(&text, "### The macOS client of busfactory");
    assert!(body.contains("--target aarch64-apple-darwin -p busfactory"));
    let workflow = doc(".github/workflows/release.yml");
    assert!(workflow.contains("cargo build --release --locked --target \"$TARGET\" -p busfactory"));
}
