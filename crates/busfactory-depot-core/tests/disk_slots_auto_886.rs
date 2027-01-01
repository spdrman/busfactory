use busfactory_depot_core::config::DepotConfig;

#[test]
fn a_bus_may_declare_disk_slots_as_the_word_auto_886() {
    let parsed = DepotConfig::parse("[buses.w1]\ndisk_slots = \"auto\"\n");
    assert!(parsed.is_ok(), "{:?}", parsed.err().map(|e| e.message));
}

#[test]
fn a_bus_may_still_declare_disk_slots_as_a_number_886() {
    let parsed = DepotConfig::parse("[buses.w1]\ndisk_slots = 2\n");
    assert!(parsed.is_ok(), "{:?}", parsed.err().map(|e| e.message));
}

#[test]
fn any_other_word_for_disk_slots_is_refused_and_names_auto_886() {
    let message = DepotConfig::parse("[buses.w1]\ndisk_slots = \"sometimes\"\n")
        .unwrap_err()
        .message;
    assert!(message.contains("auto"), "{message}");
}

#[test]
fn auto_next_to_a_disk_group_is_refused_like_a_number_886() {
    let message = DepotConfig::parse(
        "[buses.w1]\ndisk_group = \"nas\"\ndisk_slots = \"auto\"\n\n[disk_groups.nas]\ndisk_slots = 1\n",
    )
    .unwrap_err()
    .message;
    assert!(
        message.contains("both disk_group and disk_slots"),
        "{message}"
    );
}
