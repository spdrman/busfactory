use busfactory_devq_core::tuning::{spread, tune, AttemptTimes, Knobs};

fn attempt(profile: &str, to_running: f64, run: f64, timeout: u64) -> AttemptTimes {
    AttemptTimes {
        profile: profile.into(),
        queue_wait_s: 10.0,
        to_running_s: Some(to_running),
        run_s: Some(run),
        execution_timeout_s: timeout,
        report_latency_s: Some(2.0),
        timed_out: false,
    }
}

fn knobs() -> Knobs {
    Knobs {
        report_grace_s: 600,
        start_timeout_s: 600,
        queue_timeout_s: 14_400,
        execution_timeouts_s: vec![("rust".into(), 1800)],
    }
}

fn find<'a>(
    t: &'a busfactory_devq_core::tuning::Tuning,
    knob: &str,
) -> &'a busfactory_devq_core::tuning::Recommendation {
    t.recommendations
        .iter()
        .find(|r| r.knob == knob)
        .unwrap_or_else(|| panic!("no recommendation for {knob}: {:?}", t.recommendations))
}

#[test]
fn spread_gives_p50_p95_and_max() {
    let samples: Vec<f64> = (1..=100).map(f64::from).collect();
    let s = spread(&samples).unwrap();
    assert_eq!((s.p50, s.p95, s.max), (50.0, 95.0, 100.0));
    assert_eq!(spread(&[]), None);
}

#[test]
fn report_grace_covers_the_longest_outage_plus_a_margin() {
    let attempts = [attempt("rust", 5.0, 100.0, 1800)];
    let t = tune(&attempts, &[30.0, 7200.0, 90.0], &knobs());
    let r = find(&t, "report_grace");
    assert_eq!(r.current_s, 600);
    assert_eq!(r.recommended_s, 9000);
    assert!(r.reason.contains("longest outage 7200 s"));
}

#[test]
fn a_short_outage_history_still_gets_a_minimum_grace() {
    let t = tune(&[attempt("rust", 5.0, 100.0, 1800)], &[10.0], &knobs());
    assert_eq!(find(&t, "report_grace").recommended_s, 300);
    let none = tune(&[attempt("rust", 5.0, 100.0, 1800)], &[], &knobs());
    assert_eq!(find(&none, "report_grace").recommended_s, 300);
}

#[test]
fn start_timeout_sits_above_the_p99_time_to_running() {
    let attempts: Vec<_> = (1..=100)
        .map(|i| attempt("rust", f64::from(i) * 10.0, 100.0, 1800))
        .collect();
    let t = tune(&attempts, &[], &knobs());
    let r = find(&t, "start_timeout");
    assert_eq!(r.recommended_s, 1485);
    assert!(r.reason.contains("p99 time to running 990 s"));
}

#[test]
fn execution_timeout_is_recommended_per_profile_above_p99_run_time() {
    let mut attempts: Vec<_> = (1..=100)
        .map(|i| attempt("rust", 5.0, f64::from(i) * 20.0, 1800))
        .collect();
    attempts.push(attempt("web", 5.0, 40.0, 900));
    let mut k = knobs();
    k.execution_timeouts_s.push(("web".into(), 900));
    let t = tune(&attempts, &[], &k);
    assert_eq!(find(&t, "execution_timeout rust").recommended_s, 2475);
    assert_eq!(find(&t, "execution_timeout web").recommended_s, 60);
}

#[test]
fn jobs_that_timed_out_but_would_have_finished_raise_a_warning() {
    let mut cut = attempt("rust", 5.0, 1800.0, 1800);
    cut.timed_out = true;
    let others: Vec<_> = (0..9).map(|_| attempt("rust", 5.0, 1700.0, 1800)).collect();
    let mut attempts = vec![cut];
    attempts.extend(others);
    let t = tune(&attempts, &[], &knobs());
    assert!(
        t.warnings
            .iter()
            .any(|w| w.contains("rust") && w.contains("below")),
        "{:?}",
        t.warnings
    );
}

#[test]
fn a_report_grace_far_above_the_need_warns_and_one_below_it_warns() {
    let a = [attempt("rust", 5.0, 100.0, 1800)];
    let mut high = knobs();
    high.report_grace_s = 21_600;
    let t = tune(&a, &[60.0], &high);
    assert!(t
        .warnings
        .iter()
        .any(|w| w.contains("report_grace") && w.contains("far above")));
    let t = tune(&a, &[3600.0], &knobs());
    assert!(t
        .warnings
        .iter()
        .any(|w| w.contains("report_grace") && w.contains("below")));
}

#[test]
fn a_fitting_setup_has_no_warnings_and_summaries_are_filled() {
    let attempts: Vec<_> = (1..=50)
        .map(|i| attempt("rust", f64::from(i), 100.0 + f64::from(i), 1800))
        .collect();
    let mut k = knobs();
    k.report_grace_s = 400;
    k.start_timeout_s = 120;
    let t = tune(&attempts, &[100.0], &k);
    assert!(t.warnings.is_empty(), "{:?}", t.warnings);
    assert_eq!(t.to_running.unwrap().max, 50.0);
    assert_eq!(t.queue_wait.unwrap().p50, 10.0);
    assert_eq!(t.report_latency.unwrap().max, 2.0);
}
