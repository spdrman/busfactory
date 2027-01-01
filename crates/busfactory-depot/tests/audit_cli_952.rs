use busfactory_depot::cli::DepotCli;
use clap::Parser;

#[test]
fn the_audit_command_takes_repeated_kind_and_all_952() {
    DepotCli::try_parse_from(["depot", "audit", "--kind", "job_launch", "--kind", "start"])
        .unwrap_or_else(|e| panic!("--kind does not parse: {e}"));
    DepotCli::try_parse_from(["depot", "audit", "--all", "--since", "24h"])
        .unwrap_or_else(|e| panic!("--all does not parse: {e}"));
}

#[test]
fn all_and_kind_together_are_refused_952() {
    DepotCli::try_parse_from(["depot", "audit", "--kind", "start"])
        .unwrap_or_else(|e| panic!("--kind does not parse: {e}"));
    DepotCli::try_parse_from(["depot", "audit", "--kind", "start", "--all"])
        .expect_err("--all and --kind must not be accepted together");
}
