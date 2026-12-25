use busfactory_depot_core::config::DepotConfig;

#[test]
fn a_bus_can_name_the_options_of_its_work_volume() {
    let text = "[buses.mars]\nwork_volume = { type = \"ext4\", device = \"/dev/sdc1\" }\n";
    let config = DepotConfig::parse(text).unwrap();
    let bus = serde_json::to_value(&config.buses["mars"]).unwrap();
    assert_eq!(bus["work_volume"]["device"], "/dev/sdc1");
    assert_eq!(bus["work_volume"]["type"], "ext4");
}

#[test]
fn a_bus_without_a_work_volume_keeps_the_default_one() {
    let config = DepotConfig::parse("[buses.small]\ndisk = \"20GiB\"\n").unwrap();
    let bus = serde_json::to_value(&config.buses["small"]).unwrap();
    assert!(bus["work_volume"].is_null());
}
