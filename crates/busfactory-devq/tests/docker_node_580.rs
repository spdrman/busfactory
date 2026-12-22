use std::collections::BTreeMap;

use busfactory_devq::cleanup::{after_task, sweep, NodeDocker, Policy};
use busfactory_devq::cleanup_docker::connect;

fn node() -> std::sync::Arc<dyn NodeDocker> {
    let url = std::env::var("LAB_DOCKER_HOST")
        .expect("LAB_DOCKER_HOST is set by tools/devq-lab/cleanup-580.sh");
    let hosts = BTreeMap::from([("lab".to_owned(), url)]);
    connect(&hosts, "lab").unwrap().remove("lab").unwrap()
}

#[tokio::test]
#[ignore = "needs the devq lab: tools/devq-lab/cleanup-580.sh"]
async fn the_docker_calls_touch_only_what_the_pool_made_on_a_real_engine() {
    let node = node();

    let images = node.images().await.unwrap();
    let tags: Vec<String> = images.iter().flat_map(|i| i.tags.clone()).collect();
    println!("images: {tags:?}");
    assert!(tags.contains(&"registry.local/devq-rust:old".to_owned()));
    assert!(tags.contains(&"other/thing:1".to_owned()));
    let busy = images
        .iter()
        .find(|i| i.tags.contains(&"registry.local/devq-rust:busy".to_owned()))
        .unwrap();
    assert!(busy.in_use);

    let stopped: Vec<String> = node
        .stopped_containers()
        .await
        .unwrap()
        .into_iter()
        .map(|c| c.name)
        .collect();
    println!("stopped pool containers: {stopped:?}");
    assert!(
        stopped.iter().any(|n| n.starts_with("pooljob")),
        "{stopped:?}"
    );
    assert!(
        !stopped.iter().any(|n| n.starts_with("theirs")),
        "{stopped:?}"
    );

    let left = node.leftovers("devq-lab-j1-1").await.unwrap();
    println!(
        "left by the task: {:?}",
        left.iter()
            .map(|r| (r.name.clone(), r.volume))
            .collect::<Vec<_>>()
    );
    assert!(left
        .iter()
        .any(|r| !r.volume && r.name.starts_with("pooljob")));
    assert!(left.iter().any(|r| r.volume && r.name.len() == 64));
    assert!(node.leftovers("devq-lab-j1-2").await.unwrap().is_empty());

    let freed = after_task(node.as_ref(), "devq-lab-j1-1").await.unwrap();
    println!(
        "after_task freed {} bytes: {:?}",
        freed.bytes, freed.removed
    );
    assert_eq!(freed.removed.len(), 2);
    assert!(node.leftovers("devq-lab-j1-1").await.unwrap().is_empty());

    let policy = Policy {
        approved: Vec::new(),
        keep_last: 0,
        pool_repos: vec!["registry.local/devq-rust".into()],
    };
    let report = sweep(node.as_ref(), &policy, u64::MAX, &Default::default())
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
    let after: Vec<String> = node
        .images()
        .await
        .unwrap()
        .iter()
        .flat_map(|i| i.tags.clone())
        .collect();
    assert!(
        !after.contains(&"registry.local/devq-rust:old".to_owned()),
        "{after:?}"
    );
    assert!(
        after.contains(&"registry.local/devq-rust:busy".to_owned()),
        "{after:?}"
    );
    assert!(after.contains(&"other/thing:1".to_owned()), "{after:?}");
    assert!(report
        .removed
        .iter()
        .any(|r| r.kind == "container" && r.what.starts_with("pool2")));
}
