use std::collections::BTreeMap;

use busfactory_depot_core::stats::{Advice, Evidence, Seats};

fn measured() -> Advice {
    Advice {
        evidence: Evidence::Measured,
        busy_minutes: 412,
        busy_periods: 7,
        seats: Some(Seats { p50: 8, p95: 9 }),
        nominal_seats: Some(9),
        ..Advice::default()
    }
}

#[test]
fn the_measured_line_names_the_busy_minutes_and_periods_989() {
    let text = measured().render();
    assert!(
        text.contains("412 busy minutes in 7 busy periods"),
        "{text}"
    );
}

#[test]
fn seats_more_than_one_and_a_half_times_apart_say_so_989() {
    let mut advice = measured();
    advice.nominal_seats = Some(14);
    advice.apart = true;
    let text = advice.render();
    assert!(text.contains("more than 1.5 times apart"), "{text}");
    assert!(!measured().render().contains("apart"));
}

#[test]
fn a_memory_bound_fleet_prints_seats_by_reservation_and_by_peak_with_the_bus_989() {
    let mut advice = measured();
    advice.nominal_seats = Some(3);
    advice.seats_by_peak = Some(7);
    advice.binds = BTreeMap::from([("mars".to_string(), "memory".to_string())]);
    advice.binds_by_peak = BTreeMap::from([("mars".to_string(), "cpu".to_string())]);
    let text = advice.render();
    assert!(
        text.contains("memory binds on mars: 3 seats as reserved"),
        "{text}"
    );
    assert!(
        text.contains("about 7 by what the passengers used"),
        "{text}"
    );
    assert!(text.contains("cpu binds on mars"), "{text}");
}

#[test]
fn no_peak_seats_print_no_peak_sentence_989() {
    let text = measured().render();
    assert!(!text.contains("by what the passengers used"), "{text}");
}

#[test]
fn the_agents_sentence_shows_from_three_groups_and_never_under_989() {
    let mut advice = measured();
    advice.groups = 3;
    advice.agents = Some(5);
    assert!(advice
        .render()
        .contains("about 5 agents at a time (3 groups seen)"));
    advice.groups = 2;
    advice.agents = None;
    assert!(!advice.render().contains("agents"));
}
