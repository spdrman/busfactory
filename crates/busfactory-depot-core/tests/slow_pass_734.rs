use busfactory_depot_core::api::QueueResponse;
use busfactory_depot_core::journal_disk::{parse_io_pressure, parse_io_pressure_avg10};
use busfactory_depot_core::slow_pass::SlowPass;

const PRESSURE: &str = "some avg10=17.50 avg60=3.25 avg300=1.00 total=123456\nfull avg10=9.00 avg60=1.00 avg300=0.50 total=654321\n";

fn slow() -> SlowPass {
    SlowPass {
        duration_ms: 5_400,
        slowest_phase: Some("health".into()),
        slowest_phase_ms: Some(5_300),
        lock_ms: 3,
        health_ms: 5_300,
        observation_ms: 34,
        slowest_call: Some("docker info".into()),
        slowest_call_ms: Some(5_290),
        io_pressure_hundredths: Some(1_750),
        driver: None,
        backend_calls: 0,
    }
}

#[test]
fn the_ten_second_io_pressure_is_read_from_the_some_line_734() {
    assert_eq!(parse_io_pressure_avg10(PRESSURE), Some(17.5));
    assert_eq!(parse_io_pressure(PRESSURE), Some(3.25));
    assert_eq!(parse_io_pressure_avg10("nothing here"), None);
    assert_eq!(parse_io_pressure_avg10(""), None);
}

#[test]
fn the_line_names_the_phase_the_split_the_call_and_the_io_pressure_734() {
    let line = slow().detail();
    assert!(
        line.contains("slowest phase was health (5300 ms)"),
        "{line}"
    );
    assert!(line.contains("tick lock 3 ms"), "{line}");
    assert!(line.contains("health 5300 ms"), "{line}");
    assert!(line.contains("luggage 34 ms"), "{line}");
    assert!(
        line.contains("slowest call docker info (5290 ms)"),
        "{line}"
    );
    assert!(line.contains("io pressure 17.5%"), "{line}");
}

#[test]
fn parts_that_were_not_measured_are_left_out_of_the_line_734() {
    let line = SlowPass {
        slowest_call: None,
        slowest_call_ms: None,
        io_pressure_hundredths: None,
        ..slow()
    }
    .detail();
    assert!(!line.contains("slowest call"), "{line}");
    assert!(!line.contains("io pressure"), "{line}");
    assert!(line.contains("health 5300 ms"), "{line}");
}

#[test]
fn a_queue_response_from_before_the_detail_still_reads_734() {
    let old = r#"{"queued":0,"outstanding":0,"accepted_limit":1,"per_project_limit":1,"queue_timeout_seconds":60,"startable_within_timeout":0,"profiles":[],"head":null,"observed_at_ms":1,"slow_passes":"old line"}"#;
    let queue: QueueResponse = serde_json::from_str(old).unwrap();
    assert_eq!(queue.slow_pass, None);
    assert_eq!(queue.warning().as_deref(), Some("old line"));
}

#[test]
fn the_detail_survives_json_734() {
    let json = serde_json::to_string(&slow()).unwrap();
    assert_eq!(serde_json::from_str::<SlowPass>(&json).unwrap(), slow());
}
