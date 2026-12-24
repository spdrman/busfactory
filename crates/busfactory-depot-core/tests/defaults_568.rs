use busfactory_depot_core::defaults::{HostClass, PoolDefaults, SHIPPED};
use busfactory_depot_core::Arch;

fn shipped() -> PoolDefaults {
    PoolDefaults::layered(SHIPPED, None, None).unwrap()
}

#[test]
fn the_shipped_file_holds_every_decision_of_the_epic() {
    let d = shipped();
    assert_eq!(d.min_docker_major, 29);
    assert!(d.coordinator.in_container && d.coordinator.tls && d.coordinator.tokens_in_file);
    assert!(!d.coordinator.manager_runs_jobs);
    assert!(d.registry.tls && d.registry.pin_by_digest && d.registry.trust_ca_on_every_node);
    assert_eq!(d.join.role, "worker");
    assert!(d.join.include_arm64 && d.join.label_after_probe_job);
    assert_eq!(
        (d.guard.server.cpus, d.guard.server.memory.as_str()),
        (1, "4GiB")
    );
    assert!(d.guard.laptop.cpus > 1 && d.guard.laptop.memory != "4GiB");
    assert!(d.pause_benchmark_hosts);
    let routed: Vec<(&str, &str)> = d
        .routes
        .iter()
        .map(|r| (r.pattern.as_str(), r.profile.as_str()))
        .collect();
    assert!(routed.contains(&("cargo test*", "unit-test")));
    assert!(routed.contains(&("cargo build*", "build")));
    assert!(routed
        .iter()
        .any(|(p, profile)| p.contains("playwright") && *profile == "e2e"));
    for stays in ["docker *", "cargo bench*"] {
        assert!(d.local.iter().any(|l| l == stays), "{stays}");
    }
    for (alias, arch) in [
        ("rust-amd64", Arch::Amd64),
        ("rust-arm64", Arch::Arm64),
        ("playwright-amd64", Arch::Amd64),
        ("playwright-arm64", Arch::Arm64),
    ] {
        let image = &d.images[alias];
        assert_eq!((image.arch, image.build_on), (arch, arch), "{alias}");
    }
}

#[test]
fn a_user_file_changes_only_the_keys_it_names() {
    let d = PoolDefaults::layered(SHIPPED, Some("[guard.laptop]\ncpus = 3\n"), None).unwrap();
    assert_eq!(d.guard.laptop.cpus, 3);
    assert_eq!(d.guard.laptop.memory, shipped().guard.laptop.memory);
    assert_eq!(d.guard.server, shipped().guard.server);
    assert_eq!(d.routes, shipped().routes);
}

#[test]
fn the_project_beats_the_user_and_the_user_beats_the_shipped_file() {
    let user = "min_docker_major = 30\nbenchmark_hosts = [\"mercury\"]\n";
    let project = "benchmark_hosts = [\"mars\"]\n";
    let d = PoolDefaults::layered(SHIPPED, Some(user), Some(project)).unwrap();
    assert_eq!(d.min_docker_major, 30);
    assert_eq!(d.benchmark_hosts, ["mars"]);
}

#[test]
fn a_list_in_a_layer_replaces_the_list_below_it() {
    let user = "[[routes]]\nmatch = \"make*\"\nprofile = \"build\"\n";
    let d = PoolDefaults::layered(SHIPPED, Some(user), None).unwrap();
    assert_eq!(d.routes.len(), 1);
    assert_eq!(d.routes[0].pattern, "make*");
}

#[test]
fn a_mistake_names_the_layer_and_the_key() {
    let typo = PoolDefaults::layered(SHIPPED, Some("registry_tls = false\n"), None).unwrap_err();
    assert!(
        typo.message.contains("user") && typo.message.contains("registry_tls"),
        "{typo:?}"
    );
    let wrong =
        PoolDefaults::layered(SHIPPED, None, Some("min_docker_major = \"29\"\n")).unwrap_err();
    assert!(wrong.message.contains("project"), "{wrong:?}");
    let broken = PoolDefaults::layered(SHIPPED, Some("= nope"), None).unwrap_err();
    assert!(broken.message.contains("user"), "{broken:?}");
}

#[test]
fn a_route_to_a_profile_that_does_not_exist_or_a_size_that_is_not_one_is_refused() {
    let route = "[[routes]]\nmatch = \"x*\"\nprofile = \"nope\"\n";
    let e = PoolDefaults::layered(SHIPPED, Some(route), None).unwrap_err();
    assert!(e.message.contains("nope"), "{e:?}");
    let size = "[guard.server]\ncpus = 1\nmemory = \"lots\"\n";
    let e = PoolDefaults::layered(SHIPPED, Some(size), None).unwrap_err();
    assert!(e.message.contains("guard.server.memory"), "{e:?}");
    let zero = "[guard.server]\ncpus = 0\nmemory = \"4GiB\"\n";
    assert!(PoolDefaults::layered(SHIPPED, Some(zero), None).is_err());
}

#[test]
fn only_what_no_default_and_no_probe_can_answer_is_asked() {
    assert_eq!(shipped().unanswered(), ["coordinator.host"]);
    let d =
        PoolDefaults::layered(SHIPPED, Some("[coordinator]\nhost = \"higara\"\n"), None).unwrap();
    assert!(d.unanswered().is_empty());
}

#[test]
fn the_class_of_a_host_decides_its_guard_and_an_unlisted_host_gets_the_default_class() {
    let user = "[hosts.macbook]\nclass = \"laptop\"\n";
    let d = PoolDefaults::layered(SHIPPED, Some(user), None).unwrap();
    assert_eq!(d.hosts["macbook"].class, Some(HostClass::Laptop));
    assert_eq!(d.reserve_for("macbook"), &d.guard.laptop);
    assert_eq!(d.reserve_for("mars"), &d.guard.server);
}

#[test]
fn an_exported_file_carries_the_decisions_to_the_next_machine() {
    let user = "benchmark_hosts = [\"mercury\"]\ncontainers_only_hosts = [\"higara\"]\n[coordinator]\nhost = \"higara\"\n[guard.laptop]\ncpus = 4\nmemory = \"12GiB\"\n";
    let mine = PoolDefaults::layered(SHIPPED, Some(user), None).unwrap();
    let carried = PoolDefaults::layered(SHIPPED, Some(&mine.export()), None).unwrap();
    assert_eq!(carried, mine);
    let alone = PoolDefaults::layered(&mine.export(), None, None).unwrap();
    assert_eq!(alone, mine);
}

#[test]
fn load_reads_the_user_and_the_project_files_and_does_without_them() {
    let home = tempfile::tempdir().unwrap();
    let project = tempfile::tempdir().unwrap();
    assert_eq!(
        PoolDefaults::load(Some(home.path()), Some(project.path())).unwrap(),
        shipped()
    );
    std::fs::create_dir_all(home.path().join("depot")).unwrap();
    std::fs::write(
        home.path().join("depot/pool-defaults.toml"),
        "min_docker_major = 31\n",
    )
    .unwrap();
    std::fs::create_dir_all(project.path().join(".busfactory")).unwrap();
    std::fs::write(
        project.path().join(".busfactory/depot-pool.toml"),
        "pause_benchmark_hosts = false\n",
    )
    .unwrap();
    let d = PoolDefaults::load(Some(home.path()), Some(project.path())).unwrap();
    assert_eq!(d.min_docker_major, 31);
    assert!(!d.pause_benchmark_hosts);
    assert!(PoolDefaults::load(None, None).is_ok());
}
