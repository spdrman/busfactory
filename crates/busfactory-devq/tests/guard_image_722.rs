use std::collections::BTreeMap;

use busfactory_devq::guard::choose_image;
use busfactory_devq_core::worker::Arch;

#[test]
fn issue_722_the_missing_guard_image_error_names_the_script_that_builds_it() {
    for arch in [Arch::Arm64, Arch::Amd64] {
        let refused = choose_image(None, &BTreeMap::new(), None, Some(arch)).unwrap_err();
        assert!(refused.contains(arch.as_str()), "{refused}");
        assert!(refused.contains("tools/devq-guard-image.sh"), "{refused}");
    }
}

#[test]
fn issue_722_an_arm64_node_takes_its_own_listed_image_not_the_amd64_one() {
    let images = BTreeMap::from([
        ("amd64".to_owned(), "higara:5000/devq-guard@sha256:aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa".to_owned()),
        ("arm64".to_owned(), "higara:5000/devq-guard@sha256:bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb".to_owned()),
    ]);
    let chosen = choose_image(None, &images, None, Some(Arch::Arm64)).unwrap();
    assert!(chosen.ends_with(&"b".repeat(64)), "{chosen}");
}
