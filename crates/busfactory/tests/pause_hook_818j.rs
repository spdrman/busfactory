fn binary_text() -> Vec<u8> {
    std::fs::read(env!("CARGO_BIN_EXE_busfactory")).unwrap()
}

fn holds(haystack: &[u8], needle: &str) -> bool {
    haystack
        .windows(needle.len())
        .any(|w| w == needle.as_bytes())
}

#[cfg(not(debug_assertions))]
#[test]
fn a_release_build_has_no_trace_of_the_pause_hook_818j() {
    assert!(!holds(&binary_text(), "BUSFACTORY_PAUSE_AFTER_COMPARE"));
}

#[cfg(debug_assertions)]
#[test]
fn a_debug_build_has_the_pause_hook_so_the_release_check_means_something_818j() {
    assert!(holds(&binary_text(), "BUSFACTORY_PAUSE_AFTER_COMPARE"));
}
