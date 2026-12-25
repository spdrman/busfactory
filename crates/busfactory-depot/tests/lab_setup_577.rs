#![cfg(unix)]

use std::path::PathBuf;
use std::sync::{Arc, Mutex};

use busfactory_depot::connect::{ClientSetup, Files};
use busfactory_depot::executor::{ClientCheck, FleetExecutor};
use busfactory_depot::setup::FleetSetup;
use busfactory_depot_core::bus::Arch;
use busfactory_depot_core::config::DepotConfig;
use busfactory_depot_core::defaults::{FleetDefaults, ImageAlias, SHIPPED};
use busfactory_depot_core::probe::{probe_host, HostShell, HostSpec};
use busfactory_mcp::{Setup, SshShell};
use serde_json::Value;

fn env(name: &str) -> String {
    std::env::var(name)
        .unwrap_or_else(|_| panic!("{name} is not set; this test runs from setup-577.sh"))
}

fn say(label: &str, value: &Value) {
    println!(
        "== {label}\n{}",
        serde_json::to_string_pretty(value).unwrap()
    );
}

#[tokio::test]
#[ignore = "needs the depot lab: tools/depot-lab/setup-577.sh"]
async fn the_guided_setup_turns_two_bare_buses_into_a_fleet_that_ran_a_passenger_on_each() {
    let names: Vec<String> = env("LAB_BUSES").split(',').map(str::to_owned).collect();
    let arches: Vec<Arch> = env("LAB_ARCHES")
        .split(',')
        .map(|a| match a {
            "arm64" => Arch::Arm64,
            "amd64" => Arch::Amd64,
            other => panic!("unknown architecture {other}"),
        })
        .collect();
    let address = env("LAB_ADDRESS");
    let work = PathBuf::from(env("LAB_WORK"));
    let shell: Arc<dyn HostShell> = Arc::new(SshShell {
        command_time: std::time::Duration::from_secs(40 * 60),
    });
    let hosts: Vec<(HostSpec, _)> = {
        let mut found = Vec::new();
        for name in &names {
            let spec = HostSpec {
                name: name.clone(),
                ssh: Some(name.clone()),
                address: None,
            };
            let report = probe_host(shell.as_ref(), &spec).await;
            println!(
                "probe {name}: reachable {} docker {:?} arch {:?} swarm {:?}",
                report.reachable, report.docker_version, report.arch, report.swarm
            );
            assert_eq!(
                report.arch,
                Some(arches[found.len()]),
                "{name} is not the architecture the lab gave it"
            );
            found.push((spec, report));
        }
        found
    };
    let reports: Vec<_> = hosts.iter().map(|(_, r)| r.clone()).collect();

    let mut defaults = FleetDefaults::layered(SHIPPED, None, None).unwrap();
    defaults.images = arches
        .iter()
        .map(|&arch| {
            let alias = format!("lab-{}", arch.as_str());
            (
                alias,
                ImageAlias {
                    arch,
                    build_on: arch,
                    dockerfile: format!("Dockerfile.{}", arch.as_str()),
                },
            )
        })
        .collect();

    let material = work.join("material");
    let client = ClientSetup {
        url: format!("https://{address}:8787"),
        token_file: material.join("token"),
        ca_file: Some(material.join("ca.crt")),
    };
    let files = Files {
        depot: work.join("client/depot.toml"),
        busfactory: work.join("client/busfactory.toml"),
    };
    let check = Arc::new(ClientCheck {
        config: files.depot.clone(),
        images: defaults.images.clone(),
        connect: Box::new(|config| {
            Ok(Arc::new(busfactory_depot::client::HttpClient::connect(
                config,
            )?))
        }),
    });
    let executor = FleetExecutor {
        shell: shell.clone(),
        hosts: hosts.clone(),
        defaults: defaults.clone(),
        fleet: "lab".into(),
        address: address.clone(),
        public_name: address.clone(),
        material_dir: material.clone(),
        scratch: "/srv/depot".into(),
        coordinator_image: env("LAB_COORDINATOR_IMAGE"),
        registry_image: env("LAB_REGISTRY_IMAGE"),
        registry: format!("{address}:5000"),
        verify_ref: None,
        build_root: env("LAB_BUILD_ROOT"),
        queue: None,
        node_label: "depot.enabled=true".into(),
        helper_image: "alpine:3.20".into(),
        guard_image: None,
        guard_images: Default::default(),
        hook_path: "/root/.busfactory/depot-bench-hook.sh".into(),
        files: Files {
            depot: files.depot.clone(),
            busfactory: files.busfactory.clone(),
        },
        client: ClientSetup {
            url: client.url.clone(),
            token_file: client.token_file.clone(),
            ca_file: client.ca_file.clone(),
        },
        check: check.clone(),
        built: Mutex::default(),
        secrets: Mutex::default(),
    };
    let setup = FleetSetup {
        defaults,
        executor: Arc::new(executor),
        check,
        state: work.join("setup-state.json"),
        files,
        client,
    };

    let plan = setup.plan(&reports);
    say("depot_setup_plan", &plan);
    assert_eq!(plan["ready"], true, "{plan}");
    assert_eq!(plan["manager"], names[0].as_str());

    let applied = setup.apply(&reports).await;
    say("depot_setup_apply", &applied);
    assert_eq!(applied["applied"], true, "{applied}");

    let verified = setup.verify().await;
    say("depot_setup_verify", &verified);
    assert_eq!(verified["ok"], true, "{verified}");
    let ran: Vec<&str> = verified["rows"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|r| r["ran"] == true)
        .map(|r| r["bus"].as_str().unwrap())
        .collect();
    for name in &names {
        assert!(
            ran.contains(&name.as_str()),
            "no passenger ran on {name}: {verified}"
        );
    }

    let again = setup.apply(&reports).await;
    say("depot_setup_apply again", &again);
    assert_eq!(again["applied"], true, "{again}");
    assert_eq!(
        again["skipped"].as_array().unwrap().len(),
        again["done"].as_array().unwrap().len()
    );

    let config = DepotConfig::load(Some(&work.join("client/depot.toml"))).unwrap();
    println!(
        "client config: url {} images {:?}",
        config.client.url,
        config.images.keys().collect::<Vec<_>>()
    );
    let manager = &hosts[0].0;
    let services = shell
        .run(manager, "docker service ls --format '{{.Name}}'")
        .await
        .unwrap();
    println!("services on the manager:\n{services}");
    for name in &names {
        assert!(
            services.contains(&format!("depot-guard-{name}")),
            "no guard for {name}: {services}"
        );
    }
    let swarm_nodes = shell
        .run(
            manager,
            "docker node ls --format '{{.Hostname}} {{.Status}} {{.Availability}}'",
        )
        .await
        .unwrap();
    println!("swarm nodes:\n{swarm_nodes}");
    let labelled = shell
        .run(
            manager,
            "docker node ls -q --filter node.label=depot.enabled=true",
        )
        .await
        .unwrap();
    assert_eq!(labelled.lines().count(), names.len(), "{labelled}");
}
