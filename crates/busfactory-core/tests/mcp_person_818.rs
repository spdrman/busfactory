use busfactory_core::mcp_tools::{by_name, Confirmation, Needs, TABLE};

const PERSON: [&str; 2] = ["depot_setup_apply", "extension_enable"];

const RUNS_UNASKED: [&str; 4] = [
    "depot_cancel",
    "depot_retry",
    "depot_setup_plan",
    "depot_setup_verify",
];

fn acts_on_the_pool(needs: Needs) -> bool {
    matches!(needs, Needs::DepotCap(_) | Needs::HostsCap(_))
}

#[test]
fn every_row_that_acts_on_the_pool_states_whether_a_client_that_cannot_be_asked_is_refused_818() {
    let mut unstated = Vec::new();
    for row in TABLE
        .iter()
        .filter(|r| r.name.starts_with("depot_") && acts_on_the_pool(r.needs))
    {
        let refused = PERSON.contains(&row.name);
        let unasked = RUNS_UNASKED.contains(&row.name);
        if refused == unasked {
            unstated.push(format!(
                "{} is in {} of the two lists",
                row.name,
                if refused { "both" } else { "neither" }
            ));
        }
        assert_eq!(row.person, refused, "{}", row.name);
    }
    assert!(unstated.is_empty(), "{unstated:#?}");
}

#[test]
fn a_row_that_needs_a_person_asks_to_be_retyped_818() {
    for name in PERSON {
        let row = by_name(name).unwrap_or_else(|| panic!("{name} has no row"));
        assert!(row.person, "{name}");
        assert_eq!(row.confirmation, Confirmation::Retype, "{name}");
    }
    assert!(TABLE
        .iter()
        .filter(|r| r.person)
        .all(|r| PERSON.contains(&r.name)));
}

#[test]
fn extension_enable_needs_a_person_818b() {
    let enable = by_name("extension_enable").expect("extension_enable has a row");
    assert!(
        enable.person,
        "enabling an extension lets the host run its program"
    );
}
