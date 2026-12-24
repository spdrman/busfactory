use busfactory_depot_core::config::DepotConfig;

#[test]
fn a_node_can_name_the_options_of_its_work_volume() {
    let text = "[nodes.mars]\nwork_volume = { type = \"ext4\", device = \"/dev/sdc1\" }\n";
    let config = DepotConfig::parse(text).unwrap();
    let node = serde_json::to_value(&config.nodes["mars"]).unwrap();
    assert_eq!(node["work_volume"]["device"], "/dev/sdc1");
    assert_eq!(node["work_volume"]["type"], "ext4");
}

#[test]
fn a_node_without_a_work_volume_keeps_the_default_one() {
    let config = DepotConfig::parse("[nodes.small]\ndisk = \"20GiB\"\n").unwrap();
    let node = serde_json::to_value(&config.nodes["small"]).unwrap();
    assert!(node["work_volume"].is_null());
}
