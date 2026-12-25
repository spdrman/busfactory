use busfactory_depot_core::config::{DepotConfig, PassengerSpec};
use busfactory_depot_core::{Arch, ErrorCode};

fn fleet() -> DepotConfig {
    DepotConfig::parse(&format!(
        "[images.rust]\nreference = \"registry.local/depot-rust@sha256:{a}\"\n[images.rust-arm64]\nreference = \"registry.local/depot-rust-arm64@sha256:{b}\"\nplatform = {{ arch = \"arm64\" }}\n[profiles.arm-unit]\ncpu = 2\nmemory = \"4GiB\"\nexecution_timeout_seconds = 600\nimage = \"rust-arm64\"\n",
        a = "a".repeat(64),
        b = "b".repeat(64)
    ))
    .unwrap()
}

fn spec(image: &str) -> PassengerSpec {
    PassengerSpec {
        argv: vec!["uname".into(), "-m".into()],
        profile: Some("unit-test".into()),
        image: Some(image.into()),
        ..PassengerSpec::default()
    }
}

#[test]
fn an_arm64_image_alias_makes_an_arm64_passenger() {
    let config = fleet();
    let request = config.request(spec("rust-arm64")).unwrap();
    assert_eq!(request.platform.arch, Arch::Arm64);
    config.admit(&request).unwrap();
}

#[test]
fn an_amd64_image_alias_still_makes_an_amd64_passenger() {
    let config = fleet();
    let request = config.request(spec("rust")).unwrap();
    assert_eq!(request.platform.arch, Arch::Amd64);
    config.admit(&request).unwrap();
}

#[test]
fn a_profile_that_names_an_arm64_image_lands_on_arm64() {
    let config = fleet();
    let request = config
        .request(PassengerSpec {
            argv: vec!["uname".into()],
            profile: Some("arm-unit".into()),
            ..PassengerSpec::default()
        })
        .unwrap();
    assert_eq!(request.image, "rust-arm64");
    assert_eq!(request.platform.arch, Arch::Arm64);
    config.admit(&request).unwrap();
}

#[test]
fn an_alias_the_client_does_not_know_keeps_the_default_and_the_fleet_decides() {
    let config = fleet();
    let request = config.request(spec("bus")).unwrap();
    assert_eq!(request.platform.arch, Arch::Amd64);
    assert_eq!(
        config.admit(&request).unwrap_err().code,
        ErrorCode::UnknownImageAlias
    );
}

#[test]
fn an_arch_is_read_from_amd64_or_arm64_and_nothing_else() {
    assert_eq!("amd64".parse::<Arch>().unwrap(), Arch::Amd64);
    assert_eq!("arm64".parse::<Arch>().unwrap(), Arch::Arm64);
    assert!("riscv".parse::<Arch>().is_err());
}
