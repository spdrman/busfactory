mod common;

use busfactory_rigyard_trust::policy::{Policy, Verdict};
use common::*;

#[test]
fn p01_secret_locations_are_denied_at_any_depth_and_the_allow_list_decides_the_rest() {
    let policy = Policy {
        allow_paths: vec!["**".into()],
        ..Policy::default()
    };
    for denied in [
        ".env",
        "app/.env",
        ".env.local",
        ".ssh/id_rsa",
        "home/u/.ssh/config",
        ".aws/credentials",
        ".git/config",
        "sub/.git/hooks/pre-commit",
        ".npmrc",
        "a/b/.netrc",
        "certs/server.pem",
        "k/tls.key",
        "x/id_ed25519.pub",
        ".config/gh/hosts.yml",
        ".ENV",
        ".Ssh/id_rsa",
        "Certs/Server.PEM",
        "ID_RSA",
        "infra/prod.tfvars",
        "terraform.tfstate",
        ".VAULT-TOKEN",
        "deploy/Credentials.json",
        ".cargo/credentials.toml",
        ".docker/config.json",
        ".git-credentials",
    ] {
        record(
            &format!("P01 {denied} is denied"),
            policy.verdict(denied) == Verdict::Denied,
        );
    }
    for fine in [
        "src/lib.rs",
        ".gitignore",
        ".github/workflows/ci.yml",
        "environment.md",
        "keys.md",
        "docs/ssh.md",
        "envoy/main.rs",
        "docs/tfstate.md",
    ] {
        record(
            &format!("P02 {fine} is allowed under allow-all"),
            policy.verdict(fine) == Verdict::Allowed,
        );
    }
    let narrow = Policy {
        allow_paths: vec!["src/**".into(), "Cargo.toml".into(), "tests/*.rs".into()],
        ..Policy::default()
    };
    record(
        "P03 a listed directory matches",
        narrow.verdict("src/a/b.rs") == Verdict::Allowed,
    );
    record(
        "P04 a listed file matches",
        narrow.verdict("Cargo.toml") == Verdict::Allowed,
    );
    record(
        "P05 a star stays inside one directory",
        narrow.verdict("tests/a/b.rs") == Verdict::NotListed
            && narrow.verdict("tests/a.rs") == Verdict::Allowed,
    );
    record(
        "P06 everything else is not listed",
        narrow.verdict("README.md") == Verdict::NotListed,
    );
    record(
        "P07 the default policy lists nothing",
        Policy::default().verdict("src/lib.rs") == Verdict::NotListed,
    );
    record(
        "P08 a directory that an allow pattern can reach is entered",
        narrow.reaches_into("src")
            && narrow.reaches_into("src/a")
            && narrow.reaches_into("tests")
            && !narrow.reaches_into("target")
            && !narrow.reaches_into("docs"),
    );
}
