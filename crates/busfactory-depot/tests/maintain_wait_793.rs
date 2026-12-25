#[path = "common/fleet_rig.rs"]
mod fleet_rig;

use std::collections::BTreeMap;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use async_trait::async_trait;
use busfactory_depot::auth::Principal;
use busfactory_depot::cleanup::{BusDocker, ImageInfo, Janitor, Policy, Resource};
use busfactory_depot::coordinator::Coordinator;
use busfactory_depot::roster::{BusChange, Standing};
use busfactory_depot_core::backend::service_name;
use busfactory_depot_core::clock::FakeClock;
use busfactory_depot_core::config::DepotConfig;
use busfactory_depot_core::fake::FakeBackend;
use busfactory_depot_core::{ErrorCode, PassengerState};

fn operator() -> Principal {
    Principal {
        name: "op".into(),
        operator: true,
    }
}

fn change(now: bool) -> BusChange {
    BusChange {
        standing: Standing::Maintenance,
        why: "swap".into(),
        now,
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn yard_maintain_waits_for_a_running_pass_only_so_long_and_now_does_not_wait_793() {
    let dir = tempfile::tempdir().unwrap();
    let clock = Arc::new(FakeClock::at(1_000_000));
    let backend = Arc::new(FakeBackend::new(clock.clone()));
    backend.add_bus("w1", fleet_rig::size(4, 8));
    let mut config = DepotConfig::default();
    config.server.state_dir = dir.path().join("state");
    config.limits.pass_budget_ms = 100;
    let coordinator = Coordinator::open(config, None, backend.clone(), clock).unwrap();
    coordinator.reconcile().await.unwrap();
    backend.delay("health", Duration::from_millis(2_500));
    let running = coordinator.clone();
    let pass = tokio::spawn(async move { running.reconcile().await });
    tokio::time::sleep(Duration::from_millis(300)).await;

    let began = std::time::Instant::now();
    let refused = coordinator
        .set_bus(&operator(), "w1", &change(false))
        .await
        .unwrap_err();
    assert_eq!(refused.code, ErrorCode::CoordinatorUnavailable);
    assert!(refused.retryable);
    assert!(
        refused.message.contains("w1 was not changed"),
        "{}",
        refused.message
    );
    assert!(
        (Duration::from_millis(800)..Duration::from_millis(2_000)).contains(&began.elapsed()),
        "{:?}",
        began.elapsed()
    );
    assert!(
        !format!("{:?}", coordinator.roster().unwrap()).contains("Maintenance"),
        "{:?}",
        coordinator.roster().unwrap()
    );

    let began = std::time::Instant::now();
    coordinator
        .set_bus(&operator(), "w1", &change(true))
        .await
        .unwrap();
    assert!(
        began.elapsed() < Duration::from_millis(500),
        "{:?}",
        began.elapsed()
    );
    pass.await.unwrap().unwrap();
}

struct Bus {
    stopped: Vec<Resource>,
    removed: Mutex<Vec<String>>,
}

#[async_trait]
impl BusDocker for Bus {
    async fn images(&self) -> Result<Vec<ImageInfo>, String> {
        Ok(Vec::new())
    }

    async fn remove_image(&self, _id: &str) -> Result<(), String> {
        Ok(())
    }

    async fn stopped_containers(&self) -> Result<Vec<Resource>, String> {
        Ok(self.stopped.clone())
    }

    async fn remove_container(&self, id: &str) -> Result<(), String> {
        self.removed.lock().unwrap().push(id.to_owned());
        Ok(())
    }

    async fn remove_volume(&self, _id: &str) -> Result<(), String> {
        Ok(())
    }

    async fn leftovers(&self, _service: &str) -> Result<Vec<Resource>, String> {
        Ok(Vec::new())
    }
}

#[tokio::test]
async fn the_clean_up_never_removes_what_a_passenger_that_rides_now_uses_793() {
    let fleet = fleet_rig::fleet(&[("w1", fleet_rig::size(4, 8))]);
    let passenger = fleet.submit("a", 1);
    fleet.coordinator.reconcile().await.unwrap();
    assert_ne!(fleet.state(passenger), PassengerState::Queued);
    let own = service_name("local", passenger, 1);
    let bus = Arc::new(Bus {
        stopped: vec![Resource {
            id: "c1".into(),
            name: own.clone(),
            bytes: 1,
            volume: false,
            service: Some(own),
        }],
        removed: Mutex::default(),
    });
    let buses: BTreeMap<String, Arc<dyn BusDocker>> =
        [("w1".to_owned(), bus.clone() as Arc<dyn BusDocker>)].into();
    fleet.coordinator.set_janitor(Janitor {
        buses,
        policy: Policy {
            approved: Vec::new(),
            keep_last: 5,
            fleet_repos: Vec::new(),
        },
    });
    fleet.coordinator.cleanup_pass().await;
    assert!(bus.removed.lock().unwrap().is_empty(), "{:?}", bus.removed);

    fleet.finish(passenger).await;
    fleet.clock.advance(400_000);
    fleet.coordinator.cleanup_pass().await;
    assert_eq!(*bus.removed.lock().unwrap(), ["c1"]);
}
