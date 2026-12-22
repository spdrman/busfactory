use busfactory_devq_core::config::DevqConfig;
use busfactory_devq_core::resources::ResourceRequest;
use busfactory_devq_core::worker::{Availability, NodeLoad, Platform, WorkerInfo};

const GIB: u64 = 1 << 30;

fn size(cpus: u64, gib: u64) -> ResourceRequest {
    ResourceRequest {
        nano_cpus: cpus * 1_000_000_000,
        memory_bytes: gib * GIB,
    }
}

fn node(guard: Option<ResourceRequest>, hosts_coordinator: bool) -> WorkerInfo {
    WorkerInfo {
        id: "n".into(),
        hostname: "higara".into(),
        platform: Platform::default(),
        eligible: true,
        availability: Availability::Ready,
        total: size(5, 27),
        reserved: None,
        observed_at_ms: 0,
        labels: Vec::new(),
        gpus: Default::default(),
        load: None,
        held_back: None,
        guard,
        hosts_coordinator,
        host: None,
        availability_reason: None,
        disk: None,
        ineligible_reasons: Vec::new(),
    }
}

fn pool(extra: &str) -> DevqConfig {
    DevqConfig::parse(&format!("[pool]\n{extra}")).unwrap()
}

const PSI: &str = "some avg10=52.34 avg60=30.00 avg300=10.00 total=123456\nfull avg10=9.00 avg60=1.00 avg300=0.00 total=99\n";
const CALM: &str = "some avg10=0.00 avg60=0.00 avg300=0.00 total=0\nfull avg10=0.00 avg60=0.00 avg300=0.00 total=0\n";

#[test]
fn pressure_and_load_are_read_from_proc() {
    let load = NodeLoad::from_proc(CALM, PSI, CALM, "27.45 20.00 10.00 3/467 12345\n").unwrap();
    assert_eq!(
        load,
        NodeLoad {
            cpu_pct: 0,
            io_pct: 52,
            memory_pct: 0,
            load1_x100: 2745,
        }
    );
}

#[test]
fn text_that_is_not_pressure_reads_as_nothing() {
    assert_eq!(
        NodeLoad::from_proc("", PSI, CALM, "1.0 1.0 1.0 1/2 3"),
        None
    );
    assert_eq!(NodeLoad::from_proc(CALM, PSI, CALM, "busy"), None);
}

#[test]
fn io_pressure_over_the_limit_holds_a_node_back_in_words() {
    let pool = DevqConfig::default().pool;
    let load = NodeLoad {
        io_pct: 52,
        ..NodeLoad::default()
    };
    assert_eq!(pool.holds_back(&load).as_deref(), Some("io pressure 52%"));
}

#[test]
fn cpu_and_memory_pressure_hold_a_node_back_too() {
    let pool = DevqConfig::default().pool;
    let cpu = NodeLoad {
        cpu_pct: 91,
        ..NodeLoad::default()
    };
    let memory = NodeLoad {
        memory_pct: 45,
        ..NodeLoad::default()
    };
    assert_eq!(pool.holds_back(&cpu).as_deref(), Some("cpu pressure 91%"));
    assert_eq!(
        pool.holds_back(&memory).as_deref(),
        Some("memory pressure 45%")
    );
}

#[test]
fn a_calm_node_is_not_held_back() {
    let pool = DevqConfig::default().pool;
    let load = NodeLoad {
        cpu_pct: 80,
        io_pct: 30,
        memory_pct: 30,
        load1_x100: 9900,
    };
    assert_eq!(pool.holds_back(&load), None);
}

#[test]
fn the_limits_come_from_the_pool_table() {
    let config = pool("max_io_pressure = 10\nmanager_takes_jobs = false\n");
    assert!(!config.pool.manager_takes_jobs);
    let load = NodeLoad {
        io_pct: 11,
        ..NodeLoad::default()
    };
    assert_eq!(
        config.pool.holds_back(&load).as_deref(),
        Some("io pressure 11%")
    );
}

#[test]
fn a_manager_guard_no_bigger_than_a_workers_is_warned_about() {
    let config = DevqConfig::default();
    let warning = config
        .manager_guard_warning(&[node(Some(size(1, 4)), true)])
        .unwrap();
    assert!(warning.contains("higara"), "{warning}");
    assert!(warning.contains("server.reserve"), "{warning}");
}

#[test]
fn a_bigger_guard_or_a_reserve_or_no_jobs_for_the_manager_is_fine() {
    let config = DevqConfig::default();
    assert_eq!(
        config.manager_guard_warning(&[node(Some(size(2, 8)), true)]),
        None
    );
    assert_eq!(
        config.manager_guard_warning(&[node(Some(size(1, 4)), false)]),
        None
    );
    let reserved =
        DevqConfig::parse("[server]\nreserve = { cpu = \"2\", memory = \"8GiB\" }").unwrap();
    assert_eq!(
        reserved.manager_guard_warning(&[node(Some(size(1, 4)), true)]),
        None
    );
    let drained = pool("manager_takes_jobs = false\n");
    assert_eq!(
        drained.manager_guard_warning(&[node(Some(size(1, 4)), true)]),
        None
    );
}
