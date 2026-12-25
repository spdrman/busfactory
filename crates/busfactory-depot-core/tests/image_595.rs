use std::path::PathBuf;

fn dockerfile() -> String {
    std::fs::read_to_string(
        PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../docker/depot-rust/Dockerfile"),
    )
    .unwrap()
}

#[test]
fn the_image_ships_sccache_for_the_wrapper_the_cache_sets() {
    let text = dockerfile();
    assert!(text.contains("cargo install sccache"));
    assert!(text.contains("COPY --from=sccache"));
    assert!(text.contains("/usr/local/bin/sccache"));
}

#[test]
fn the_cache_directories_exist_and_belong_to_the_passenger_user_so_new_volumes_inherit_that() {
    let text = dockerfile();
    for dir in [
        "/home/depot/.cargo/registry",
        "/home/depot/.cargo/git",
        "/home/depot/.sccache",
    ] {
        assert!(text.contains(dir), "{dir}");
    }
    assert!(text.contains("install -d -o depot -g depot"));
}
