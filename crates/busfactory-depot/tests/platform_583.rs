use busfactory_depot::cli::{Action, DepotCli};
use clap::Parser;

#[test]
fn run_and_submit_take_a_platform() {
    for action in ["run", "submit"] {
        for (arch, shown) in [("amd64", "Amd64"), ("arm64", "Arm64")] {
            let passenger = match DepotCli::try_parse_from([
                "depot",
                action,
                "--platform",
                arch,
                "--profile",
                "lint",
                "--",
                "true",
            ])
            .map(|c| c.action)
            {
                Ok(Some(Action::Run { passenger, .. } | Action::Submit(passenger))) => passenger,
                other => panic!("{action} --platform {arch}: {other:?}"),
            };
            assert!(
                format!("{passenger:?}").contains(&format!("platform: Some({shown})")),
                "{passenger:?}"
            );
        }
        assert!(
            DepotCli::try_parse_from(["depot", action, "--platform", "riscv", "--", "true"])
                .is_err()
        );
    }
}

#[test]
fn no_platform_flag_leaves_the_choice_to_the_image() {
    let passenger =
        match DepotCli::try_parse_from(["depot", "run", "--profile", "lint", "--", "true"])
            .map(|c| c.action)
        {
            Ok(Some(Action::Run { passenger, .. })) => passenger,
            other => panic!("{other:?}"),
        };
    assert!(
        format!("{passenger:?}").contains("platform: None"),
        "{passenger:?}"
    );
}
