use busfactory_depot_core::config::DepotConfig;
use busfactory_depot_core::worker::NodeLoad;

fn pool(extra: &str) -> DepotConfig {
    DepotConfig::parse(&format!("[pool]\n{extra}")).unwrap()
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
            cpu_busy_pct: None,
        }
    );
}

#[test]
fn text_that_is_not_pressure_reads_as_nothing() {
    assert_eq!(NodeLoad::from_proc("", PSI, CALM, "1.0 1.0 1.0 1/2 3"), None);
    assert_eq!(NodeLoad::from_proc(CALM, PSI, CALM, "busy"), None);
}

#[test]
fn io_pressure_over_the_limit_holds_a_node_back_in_words() {
    let pool = DepotConfig::default().pool;
    let load = NodeLoad {
        io_pct: 52,
        ..NodeLoad::default()
    };
    assert_eq!(pool.holds_back(&load, None).as_deref(), Some("io pressure 52%"));
}

#[test]
fn cpu_and_memory_pressure_hold_a_node_back_too() {
    let pool = DepotConfig::default().pool;
    let cpu = NodeLoad {
        cpu_pct: 91,
        cpu_busy_pct: Some(91),
        ..NodeLoad::default()
    };
    let memory = NodeLoad {
        memory_pct: 45,
        ..NodeLoad::default()
    };
    assert_eq!(pool.holds_back(&cpu, None).as_deref(), Some("cpu 91% busy, pressure 91%"));
    assert_eq!(pool.holds_back(&memory, None).as_deref(), Some("memory pressure 45%"));
}

#[test]
fn a_calm_node_is_not_held_back() {
    let pool = DepotConfig::default().pool;
    let load = NodeLoad {
        cpu_pct: 80,
        io_pct: 30,
        memory_pct: 30,
        load1_x100: 9900,
        cpu_busy_pct: None,
    };
    assert_eq!(pool.holds_back(&load, None), None);
}

#[test]
fn the_limits_come_from_the_pool_table() {
    let config = pool("max_io_pressure = 10\nmanager_takes_jobs = false\n");
    assert!(!config.pool.manager_takes_jobs);
    let load = NodeLoad {
        io_pct: 11,
        ..NodeLoad::default()
    };
    assert_eq!(config.pool.holds_back(&load, None).as_deref(), Some("io pressure 11%"));
}
