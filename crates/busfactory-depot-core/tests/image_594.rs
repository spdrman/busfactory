use std::path::PathBuf;

fn root() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../..")
}

fn dockerfile() -> String {
    std::fs::read_to_string(root().join("docker/depot-rust/Dockerfile")).unwrap()
}

fn runtime_stage(text: &str) -> String {
    text.split("\nFROM ${BASE}\n")
        .nth(1)
        .expect("a runtime stage")
        .to_string()
}

#[test]
fn rustup_lives_under_the_cargo_home_the_image_sets() {
    let stage = runtime_stage(&dockerfile());
    assert!(stage.contains("ENV CARGO_HOME=/home/depot/.cargo"));
    assert!(
        stage.contains("/usr/local/cargo/bin") && stage.contains("/home/depot/.cargo/bin"),
        "the rustup binaries have to be put under CARGO_HOME"
    );
    assert!(
        stage.contains("PATH=/home/depot/.cargo/bin:"),
        "the CARGO_HOME bin directory goes first on PATH"
    );
}

#[test]
fn the_toolchains_baked_in_come_from_a_build_argument() {
    let text = dockerfile();
    assert!(text.contains("ARG TOOLCHAINS=\"1.89 1.99\""));
    let stage = runtime_stage(&text);
    assert!(
        stage.contains("${TOOLCHAINS}"),
        "the argument has to drive the install"
    );
}

#[test]
fn the_build_runs_rustup_as_the_passenger_user_and_fails_when_it_cannot() {
    let stage = runtime_stage(&dockerfile());
    let after_user = stage
        .split("USER 10001:10001")
        .nth(1)
        .expect("USER before the check");
    assert!(
        after_user.contains("check-rustup.sh"),
        "a RUN after USER runs the check"
    );
    let script = std::fs::read_to_string(root().join("docker/depot-rust/check-rustup.sh")).unwrap();
    assert!(script.contains("rustup toolchain list"));
    assert!(script.contains("rustup toolchain install"));
    assert!(script.contains("id -u"), "the script insists on uid 10001");
}
