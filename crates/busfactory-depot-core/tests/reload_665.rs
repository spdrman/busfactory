use busfactory_depot_core::config::DepotConfig;

fn parse(text: &str) -> DepotConfig {
    DepotConfig::parse(text).unwrap()
}

const BEFORE: &str = "[pool]\nname = \"home\"\nexpected_workers = [\"MARS\"]\n[server]\nlisten = \"127.0.0.1:8787\"\n[limits]\nretention_days = 3\n";

#[test]
fn the_safe_sections_take_the_new_values_and_the_changed_keys_are_listed() {
    let before = parse(BEFORE);
    let next = parse(&BEFORE.replace("retention_days = 3", "retention_days = 9").replace("[\"MARS\"]", "[\"MARS\", \"NAS\"]"));
    let reloaded = before.reloaded(next);
    assert_eq!(reloaded.config.limits.retention_days, 9);
    assert_eq!(reloaded.config.pool.expected_workers, ["MARS", "NAS"]);
    assert_eq!(reloaded.changed, ["limits.retention_days", "pool.expected_workers"]);
    assert!(reloaded.restart_needed.is_empty());
}

#[test]
fn a_server_change_says_it_needs_a_restart_and_keeps_the_old_value() {
    let before = parse(BEFORE);
    let next = parse(&BEFORE.replace("127.0.0.1:8787", "127.0.0.1:9999"));
    let reloaded = before.reloaded(next);
    assert_eq!(reloaded.config.server.listen, "127.0.0.1:8787");
    assert_eq!(reloaded.restart_needed, ["server.listen"]);
    assert!(reloaded.changed.is_empty());
}

#[test]
fn the_pool_name_is_not_reloadable() {
    let before = parse(BEFORE);
    let reloaded = before.reloaded(parse(&BEFORE.replace("home", "work")));
    assert_eq!(reloaded.config.pool.name, "home");
    assert_eq!(reloaded.restart_needed, ["pool.name"]);
}

#[test]
fn deleting_a_nodes_table_keeps_its_role_and_asks_for_a_restart() {
    let with_role = format!("{BEFORE}[nodes.HIGARA]\nrole = \"control\"\n");
    let before = parse(&with_role);
    let reloaded = before.reloaded(parse(BEFORE));
    assert_eq!(reloaded.config.nodes["HIGARA"].role, Some(busfactory_depot_core::config::Role::Control));
    assert_eq!(reloaded.restart_needed, ["nodes.HIGARA.role"]);
}

#[test]
fn an_unchanged_file_changes_nothing() {
    let before = parse(BEFORE);
    let reloaded = before.reloaded(parse(BEFORE));
    assert!(reloaded.changed.is_empty() && reloaded.restart_needed.is_empty());
    assert_eq!(reloaded.config, before);
}

#[test]
fn nodes_images_and_profiles_reload_and_are_named_by_key() {
    let before = parse(BEFORE);
    let next = parse(&format!("{BEFORE}[nodes.MARS]\ngpus = 1\n"));
    let reloaded = before.reloaded(next);
    assert_eq!(reloaded.config.nodes["MARS"].gpus, 1);
    assert!(reloaded.changed.iter().any(|k| k.starts_with("nodes.MARS")), "{:?}", reloaded.changed);
}
