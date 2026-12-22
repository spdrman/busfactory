use busfactory_devq_core::tuning::{tune, AttemptTimes, Knobs};

fn run_of(profile: &str, run: f64, timeout: u64) -> AttemptTimes {
    AttemptTimes {
        profile: profile.into(),
        queue_wait_s: 1.0,
        to_running_s: Some(5.0),
        run_s: Some(run),
        execution_timeout_s: timeout,
        report_latency_s: Some(1.0),
        timed_out: false,
    }
}

fn knobs(grace: u64, timeout: u64) -> Knobs {
    Knobs {
        report_wait_s: grace,
        start_timeout_s: 600,
        queue_timeout_s: 14_400,
        execution_timeouts_s: vec![("rust".into(), timeout)],
    }
}

#[test]
fn a_timeout_change_says_how_many_attempts_it_would_have_cut() {
    let attempts: Vec<_> = (1..=10)
        .map(|i| run_of("rust", f64::from(i) * 100.0, 600))
        .collect();
    let t = tune(&attempts, &[], &knobs(600, 600));
    assert!(
        t.effects.contains(
            &"execution_timeout rust: 4 of 10 attempts lasted past the current 600 s, 0 past the recommended 1250 s"
                .to_string()
        ),
        "{:?}",
        t.effects
    );
}

#[test]
fn a_grace_change_says_how_many_outages_outlasted_it() {
    let attempts = [run_of("rust", 100.0, 1800)];
    let t = tune(&attempts, &[100.0, 700.0, 7200.0], &knobs(600, 1800));
    assert!(
        t.effects.contains(
            &"report_wait: 2 of 3 outages lasted past the current 600 s, 0 past the recommended 9000 s"
                .to_string()
        ),
        "{:?}",
        t.effects
    );
}

#[test]
fn no_data_means_no_effect_lines_for_it() {
    let t = tune(&[], &[], &knobs(600, 1800));
    assert!(t
        .effects
        .iter()
        .all(|e| !e.starts_with("execution_timeout")));
}
