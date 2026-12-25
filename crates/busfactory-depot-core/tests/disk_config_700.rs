use busfactory_depot_core::config::DepotConfig;

fn refused(text: &str) -> String {
    DepotConfig::parse(text).unwrap_err().message
}

#[test]
fn issue_700_a_bus_naming_a_disk_group_nobody_declared_is_refused() {
    let message =
        refused("[buses.w1]\ndisk_group = \"nass\"\n\n[disk_groups.nas]\ndisk_slots = 1\n");
    assert!(message.contains("nass"), "{message}");
}

#[test]
fn issue_700_zero_disk_slots_on_a_bus_are_refused() {
    let message = refused("[buses.w1]\ndisk_slots = 0\n");
    assert!(message.contains("disk_slots"), "{message}");
}

#[test]
fn issue_700_zero_disk_slots_on_a_group_are_refused() {
    let message = refused("[disk_groups.nas]\ndisk_slots = 0\n");
    assert!(message.contains("disk_slots"), "{message}");
}

#[test]
fn issue_700_a_bus_with_a_group_and_its_own_slots_is_refused() {
    let message = refused(
        "[buses.w1]\ndisk_group = \"nas\"\ndisk_slots = 2\n\n[disk_groups.nas]\ndisk_slots = 1\n",
    );
    assert!(
        message.contains("w1") && message.contains("disk_slots"),
        "{message}"
    );
}

#[test]
fn issue_700_a_declared_group_and_positive_slots_load() {
    DepotConfig::parse("[buses.w1]\ndisk_group = \"nas\"\n\n[buses.w2]\ndisk_slots = 2\n\n[disk_groups.nas]\ndisk_slots = 1\n").unwrap();
}
