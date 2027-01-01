use std::sync::Arc;

use busfactory_depot::auth::Principal;
use busfactory_depot::coordinator::Coordinator;
use busfactory_depot_core::bus::BusLoad;
use busfactory_depot_core::clock::FakeClock;
use busfactory_depot_core::config::{DepotConfig, Image, PassengerSpec};
use busfactory_depot_core::driver::service_name;
use busfactory_depot_core::fake::FakeDriver;
use busfactory_depot_core::{
    Arch, Availability, BusInfo, PassengerState, Platform, ResourceRequest, TicketId,
};

const GIB: u64 = 1 << 30;

fn size(cpus: u64, gib: u64) -> ResourceRequest {
    ResourceRequest {
        nano_cpus: cpus * 1_000_000_000,
        memory_bytes: gib * GIB,
    }
}

fn alice() -> Principal {
    Principal {
        name: "alice".into(),
        operator: false,
    }
}

fn bus(id: &str, arch: Arch, total: ResourceRequest) -> BusInfo {
    BusInfo {
        id: id.into(),
        hostname: id.into(),
        platform: Platform { arch },
        eligible: true,
        availability: Availability::Ready,
        total,
        reserved: None,
        observed_at_ms: 0,
        ineligible_reasons: Vec::new(),
        labels: Vec::new(),
        exclusive: Vec::new(),
        hardware: None,
        engine: None,
        declared: None,
        gpus: Default::default(),
        load: None,
        held_back: None,
        guard: None,
        hosts_coordinator: false,
        driver: None,
        disk_note: None,
        disk_cache_bytes: None,
        queues: Vec::new(),
        lent_to: Vec::new(),
        host: None,
        availability_reason: None,
        disk: None,
    }
}

struct Fleet {
    _dir: tempfile::TempDir,
    clock: Arc<FakeClock>,
    backend: Arc<FakeDriver>,
    config: DepotConfig,
    coordinator: Arc<Coordinator>,
}

fn fleet(fleet_table: &str) -> Fleet {
    let dir = tempfile::tempdir().unwrap();
    let clock = Arc::new(FakeClock::at(1_000_000));
    let backend = Arc::new(FakeDriver::new(clock.clone()));
    backend.add_bus_info(bus("amd-big", Arch::Amd64, size(8, 16)));
    backend.add_bus_info(bus("amd-small", Arch::Amd64, size(2, 4)));
    backend.add_bus_info(bus("arm-mid", Arch::Arm64, size(4, 8)));
    let mut config = DepotConfig::parse(&format!(
        "[fleet]\nbus_engines = {{ amd-big = \"tcp://127.0.0.1:1\", amd-small = \"tcp://127.0.0.1:1\", arm-mid = \"tcp://127.0.0.1:1\" }}\n{fleet_table}"
    ))
    .unwrap();
    config.server.state_dir = dir.path().join("state");
    config.server.bus_url = Some("https://coordinator.local:8787".into());
    for (alias, arch) in [("rust", Arch::Amd64), ("rust-arm64", Arch::Arm64)] {
        config.images.insert(
            alias.into(),
            Image {
                reference: format!("registry.local/depot-rust@sha256:{}", "a".repeat(64)),
                platform: Platform { arch },
                toolchains: Vec::new(),
            },
        );
    }
    let coordinator =
        Coordinator::open(config.clone(), None, backend.clone(), clock.clone()).unwrap();
    coordinator.report_load(
        "amd-big",
        BusLoad {
            cpu_pct: 4,
            io_pct: 10,
            memory_pct: 1,
            load1_x100: 100,
            cpu_busy_pct: None,
        },
    );
    Fleet {
        _dir: dir,
        clock,
        backend,
        config,
        coordinator,
    }
}

struct Lcg(u64);

impl Lcg {
    fn next(&mut self, below: u64) -> u64 {
        self.0 = self
            .0
            .wrapping_mul(6364136223846793005)
            .wrapping_add(1442695040888963407);
        (self.0 >> 33) % below
    }
}

fn passenger_spec(key: &str, cpus: u64, image: &str, cache: Option<&str>) -> PassengerSpec {
    PassengerSpec {
        argv: vec!["cargo".into(), "test".into()],
        cpu: Some(cpus.to_string()),
        memory: Some(format!("{cpus}GiB")),
        image: Some(image.into()),
        platform: Some(Platform {
            arch: if image == "rust-arm64" {
                Arch::Arm64
            } else {
                Arch::Amd64
            },
        }),
        idempotency_key: Some(key.into()),
        cache_key: cache.map(Into::into),
        ..PassengerSpec::default()
    }
}

async fn trace_of(fleet_table: &str) -> String {
    let fleet = fleet(fleet_table);
    let mut dice = Lcg(747);
    let mut passengers: Vec<(TicketId, String)> = Vec::new();
    let mut placed: Vec<Option<String>> = Vec::new();
    let mut running: Vec<usize> = Vec::new();
    for wave in 0..8 {
        for n in 0..5 {
            let key = format!("passenger-{wave}-{n}");
            let cpus = 1 + dice.next(3);
            let request = match dice.next(4) {
                0 => fleet
                    .config
                    .any_arch(passenger_spec(&key, 1, "rust", None))
                    .unwrap(),
                1 => fleet
                    .config
                    .request(passenger_spec(&key, 2, "rust", None))
                    .unwrap(),
                2 => fleet
                    .config
                    .request(passenger_spec(&key, 1, "rust-arm64", None))
                    .unwrap(),
                _ => fleet
                    .config
                    .any_arch(passenger_spec(
                        &key,
                        cpus,
                        "rust",
                        Some(&format!("cache-{}", dice.next(3))),
                    ))
                    .unwrap(),
            };
            let id = fleet
                .coordinator
                .submit(&alice(), &request)
                .unwrap()
                .ticket_id;
            passengers.push((id, key));
            placed.push(None);
        }
        for _ in 0..3 {
            fleet.coordinator.reconcile().await.unwrap();
        }
        for (i, (id, _)) in passengers.iter().enumerate() {
            let status = fleet.coordinator.status(&alice(), *id).unwrap();
            if placed[i].is_none() && status.state != PassengerState::Queued {
                placed[i] = Some(format!(
                    "{}@{}",
                    status.trip.bus_id.unwrap_or_default(),
                    wave
                ));
                running.push(i);
            }
        }
        let mut still = Vec::new();
        for i in running.drain(..) {
            if dice.next(2) == 0 {
                fleet
                    .backend
                    .finish(&service_name("local", passengers[i].0, 1), 0);
            } else {
                still.push(i);
            }
        }
        running = still;
        fleet.clock.advance(1_000 * dice.next(90));
        for _ in 0..3 {
            fleet.coordinator.reconcile().await.unwrap();
        }
    }
    passengers
        .iter()
        .zip(&placed)
        .map(|((_, key), at)| format!("{key}={}", at.as_deref().unwrap_or("queued")))
        .collect::<Vec<_>>()
        .join(" ")
}

const BEFORE_747: &str = "passenger-0-0=arm-mid@0 passenger-0-1=arm-mid@0 passenger-0-2=amd-big@0 passenger-0-3=amd-small@0 passenger-0-4=arm-mid@0 passenger-1-0=amd-big@2 passenger-1-1=amd-big@2 passenger-1-2=arm-mid@1 passenger-1-3=arm-mid@1 passenger-1-4=amd-big@2 passenger-2-0=amd-big@2 passenger-2-1=arm-mid@2 passenger-2-2=arm-mid@2 passenger-2-3=amd-big@3 passenger-2-4=amd-big@3 passenger-3-0=amd-small@3 passenger-3-1=arm-mid@4 passenger-3-2=amd-big@4 passenger-3-3=arm-mid@3 passenger-3-4=amd-small@4 passenger-4-0=arm-mid@4 passenger-4-1=arm-mid@5 passenger-4-2=arm-mid@5 passenger-4-3=amd-big@5 passenger-4-4=amd-big@5 passenger-5-0=arm-mid@5 passenger-5-1=arm-mid@6 passenger-5-2=amd-big@6 passenger-5-3=amd-big@6 passenger-5-4=arm-mid@6 passenger-6-0=amd-small@7 passenger-6-1=amd-small@7 passenger-6-2=amd-big@6 passenger-6-3=amd-big@6 passenger-6-4=queued passenger-7-0=amd-big@7 passenger-7-1=queued passenger-7-2=queued passenger-7-3=queued passenger-7-4=queued";

#[tokio::test]
async fn the_default_places_every_passenger_as_the_rule_before_747_did() {
    assert_eq!(trace_of("").await, BEFORE_747);
}
