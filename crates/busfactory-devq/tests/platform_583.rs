use busfactory_devq::cli::{Action, DevqCli};
use clap::Parser;

#[test]
fn run_and_submit_take_a_platform() {
    for action in ["run", "submit"] {
        for (arch, shown) in [("amd64", "Amd64"), ("arm64", "Arm64")] {
            let job = match DevqCli::try_parse_from([
                "devq",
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
                Ok(Some(Action::Run { job, .. } | Action::Submit(job))) => job,
                other => panic!("{action} --platform {arch}: {other:?}"),
            };
            assert!(
                format!("{job:?}").contains(&format!("platform: Some({shown})")),
                "{job:?}"
            );
        }
        assert!(
            DevqCli::try_parse_from(["devq", action, "--platform", "riscv", "--", "true"]).is_err()
        );
    }
}

#[test]
fn no_platform_flag_leaves_the_choice_to_the_image() {
    let job = match DevqCli::try_parse_from(["devq", "run", "--profile", "lint", "--", "true"])
        .map(|c| c.action)
    {
        Ok(Some(Action::Run { job, .. })) => job,
        other => panic!("{other:?}"),
    };
    assert!(format!("{job:?}").contains("platform: None"), "{job:?}");
}
