use busfactory_depot_core::config::{DepotConfig, Image, PassengerSpec};
use busfactory_depot_core::toolchain::warnings;
use busfactory_depot_core::{Arch, Platform};

fn config(amd: &[&str], arm: &[&str]) -> DepotConfig {
    let mut config = DepotConfig::default();
    for (alias, arch, toolchains) in [("rust", Arch::Amd64, amd), ("rust-arm64", Arch::Arm64, arm)]
    {
        config.images.insert(
            alias.into(),
            Image {
                reference: format!("registry.local/depot-rust@sha256:{}", "a".repeat(64)),
                platform: Platform { arch },
                toolchains: toolchains.iter().map(|t| t.to_string()).collect(),
            },
        );
    }
    config
}

fn spec() -> PassengerSpec {
    PassengerSpec {
        argv: vec!["cargo".into(), "test".into()],
        cpu: Some("1".into()),
        memory: Some("1GiB".into()),
        ..PassengerSpec::default()
    }
}

fn tree() -> tempfile::TempDir {
    let dir = tempfile::tempdir().unwrap();
    std::fs::write(
        dir.path().join("rust-toolchain.toml"),
        "[toolchain]\nchannel = \"1.89\"\n",
    )
    .unwrap();
    dir
}

#[test]
fn a_partner_without_the_pinned_toolchain_gets_its_own_warning_805() {
    let config = config(&["1.89"], &["1.80"]);
    let request = config.request(spec()).unwrap();
    assert_eq!(request.alternatives.len(), 2);
    let said = warnings(&config, &request, tree().path());
    assert_eq!(said.len(), 1, "{said:?}");
    assert!(
        said[0].contains("rust-arm64") && said[0].contains("1.80"),
        "{said:?}"
    );
}

#[test]
fn a_pair_that_has_the_toolchain_warns_about_nothing_805() {
    let config = config(&["1.89"], &["1.89"]);
    let request = config.request(spec()).unwrap();
    assert!(warnings(&config, &request, tree().path()).is_empty());
}
