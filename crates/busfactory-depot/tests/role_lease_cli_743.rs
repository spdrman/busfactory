use busfactory_depot::cli::{Action, DepotCli, NodeAction};
use busfactory_depot_core::config::Role;
use clap::Parser;

#[test]
fn node_role_takes_a_for_duration_743() {
    let cli =
        DepotCli::try_parse_from(["depot", "node", "role", "colima", "worker", "--for", "45m"])
            .unwrap();
    match cli.action {
        Some(Action::Node(NodeAction::Role {
            name, role, lease, ..
        })) => {
            assert_eq!(
                (name.as_str(), role, lease.as_deref()),
                ("colima", Role::Worker, Some("45m"))
            )
        }
        other => panic!("{other:?}"),
    }
}

#[test]
fn node_role_without_for_is_not_a_lease_743() {
    let cli = DepotCli::try_parse_from(["depot", "node", "role", "colima", "worker"]).unwrap();
    match cli.action {
        Some(Action::Node(NodeAction::Role { lease, .. })) => assert_eq!(lease, None),
        other => panic!("{other:?}"),
    }
}

#[test]
fn a_for_that_is_not_a_duration_is_refused_743() {
    assert!(DepotCli::try_parse_from([
        "depot", "node", "role", "colima", "worker", "--for", "soon"
    ])
    .is_err());
}
