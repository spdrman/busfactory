use std::collections::BTreeMap;

use busfactory_depot::cleanup::{after_task, sweep, BusDocker, Policy};
use busfactory_depot::cleanup_docker::connect;

fn bus() -> std::sync::Arc<dyn BusDocker> {
    let url = std::env::var("LAB_DOCKER_HOST")
        .expect("LAB_DOCKER_HOST is set by tools/depot-lab/cleanup-580.sh");
    let hosts = BTreeMap::from([("lab".to_owned(), url)]);
    connect(&hosts, "lab").unwrap().remove("lab").unwrap()
}

#[tokio::test]
#[ignore = "needs the depot lab: tools/depot-lab/cleanup-580.sh"]
async fn the_docker_calls_touch_only_what_the_fleet_made_on_a_real_engine() {
    let bus = bus();

    let images = bus.images().await.unwrap();
    let tags: Vec<String> = images.iter().flat_map(|i| i.tags.clone()).collect();
    println!("images: {tags:?}");
    assert!(tags.contains(&"registry.local/depot-rust:old".to_owned()));
    assert!(tags.contains(&"other/thing:1".to_owned()));
    let busy = images
        .iter()
        .find(|i| {
            i.tags
                .contains(&"registry.local/depot-rust:busy".to_owned())
        })
        .unwrap();
    assert!(busy.in_use);

    let stopped: Vec<String> = bus
        .stopped_containers()
        .await
        .unwrap()
        .into_iter()
        .map(|c| c.name)
        .collect();
    println!("stopped fleet containers: {stopped:?}");
    assert!(
        stopped.iter().any(|n| n.starts_with("fleetpassenger")),
        "{stopped:?}"
    );
    assert!(
        !stopped.iter().any(|n| n.starts_with("theirs")),
        "{stopped:?}"
    );

    let left = bus.leftovers("depot-lab-j1-1").await.unwrap();
    println!(
        "left by the task: {:?}",
        left.iter()
            .map(|r| (r.name.clone(), r.volume))
            .collect::<Vec<_>>()
    );
    assert!(left
        .iter()
        .any(|r| !r.volume && r.name.starts_with("fleetpassenger")));
    assert!(left.iter().any(|r| r.volume && r.name.len() == 64));
    assert!(bus.leftovers("depot-lab-j1-2").await.unwrap().is_empty());

    let freed = after_task(bus.as_ref(), "depot-lab-j1-1").await.unwrap();
    println!(
        "after_task freed {} bytes: {:?}",
        freed.bytes, freed.removed
    );
    assert_eq!(freed.removed.len(), 2);
    assert!(bus.leftovers("depot-lab-j1-1").await.unwrap().is_empty());

    let policy = Policy {
        approved: Vec::new(),
        keep_last: 0,
        fleet_repos: vec!["registry.local/depot-rust".into()],
    };
    let report = sweep(
        bus.as_ref(),
        &policy,
        u64::MAX,
        &|| Some(Default::default()),
    )
    .await
    .unwrap();
    println!(
        "sweep removed {:?} failed {:?}",
        report
            .removed
            .iter()
            .map(|r| (r.kind, r.what.clone()))
            .collect::<Vec<_>>(),
        report.failed
    );
    let after: Vec<String> = bus
        .images()
        .await
        .unwrap()
        .iter()
        .flat_map(|i| i.tags.clone())
        .collect();
    assert!(
        !after.contains(&"registry.local/depot-rust:old".to_owned()),
        "{after:?}"
    );
    assert!(
        after.contains(&"registry.local/depot-rust:busy".to_owned()),
        "{after:?}"
    );
    assert!(after.contains(&"other/thing:1".to_owned()), "{after:?}");
    assert!(report
        .removed
        .iter()
        .any(|r| r.kind == "container" && r.what.starts_with("fleet2")));
}
