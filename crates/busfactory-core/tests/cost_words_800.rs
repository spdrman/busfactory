use busfactory_core::route::cost_words::{stops_once, CostOf};
use busfactory_core::RunCost;
use serde_json::{json, Value};

const FIRST: &str = "Stops once the cost it knows of reaches this. Each working shift or CLI can go over by one message.";

fn plan(stops: &[(&str, &str, bool)]) -> Value {
    let stops = stops
        .iter()
        .map(|(key, runtime, live)| json!({ "key": key, "runtime": runtime, "live": live }));
    json!({ "stops": stops.collect::<Vec<_>>(), "envelope": {} })
}

fn run(plan: &Value, headless: bool) -> String {
    stops_once("this", &CostOf::Run { plan, headless })
}

#[test]
fn issue_800_the_cost_sentence_names_only_what_the_route_has() {
    let whole = "Headless Claude Code stops (b) can go over by the whole stop.";
    let silent = "Codex and Gemini stops (c, d) report no cost, so this can't stop them.";
    let own = ("a", "busfactory", false);
    let claude = ("b", "cli.claude", false);
    let live = ("b", "cli.claude", true);
    let (codex, gemini) = (("c", "cli.codex", false), ("d", "cli.gemini", false));
    for (stops, says) in [
        (vec![own, live], FIRST.to_owned()),
        (vec![own, claude], format!("{FIRST} {whole}")),
        (vec![own, codex, gemini], format!("{FIRST} {silent}")),
        (
            vec![claude, codex, gemini],
            format!("{FIRST} {whole} {silent}"),
        ),
    ] {
        assert_eq!(run(&plan(&stops), false), says);
    }
    assert_eq!(run(&plan(&[own, live]), true), format!("{FIRST} {whole}"));
    let many = ["e", "f", "g", "h", "i"].map(|key| (key, "cli.claude", false));
    assert!(run(&plan(&many), false).contains("(e, f, g and 2 more)"));
    assert_eq!(stops_once("this", &CostOf::OneDriver), FIRST);
    let general = stops_once("this", &CostOf::Unknown);
    assert_eq!(
        general,
        format!("{FIRST} {whole} {silent}")
            .replace(" (b)", "")
            .replace(" (c, d)", "")
    );
}

#[test]
fn issue_800_a_route_of_codex_stops_says_that_the_number_stops_nothing() {
    let mut plan = plan(&[("a", "cli.codex", false), ("b", "cli.gemini", false)]);
    let says = "can't stop anything in this route: Codex and Gemini stops (a, b) report no cost. What does hold: each try of a stop ends after 30 minutes at most";
    assert_eq!(run(&plan, false), format!("This number {says}."));
    plan["envelope"]["max_wall_seconds"] = json!(600);
    let last = "and no stop starts after 600 seconds.";
    assert_eq!(run(&plan, false), format!("This number {says}, {last}"));
    let of = CostOf::Run {
        plan: &plan,
        headless: false,
    };
    assert!(stops_once("~$0.50", &of).starts_with("~$0.50 can't stop anything"));
}

#[test]
fn issue_800_a_limit_for_live_stops_names_the_stops_it_does_not_count() {
    let plan = plan(&[
        ("a", "cli.claude", true),
        ("b", "busfactory", false),
        ("c", "cli.codex", false),
    ]);
    let says = stops_once("this", &CostOf::LiveOnly(&plan));
    assert_eq!(
        says,
        format!("{FIRST} Only live stops count for it, and it can't stop the others (b, c).")
    );
}

#[test]
fn issue_800_a_resumed_run_names_the_limit_and_what_was_spent_before() {
    let run = RunCost::new(None);
    run.allow_only(1.0, 0.82);
    run.add(0.47);
    let says = "max_cost_usd reached: the limit is $1.00, $0.8200 was spent before this run and $0.4700 by it";
    assert_eq!(run.over().as_deref(), Some(says));
    let run = RunCost::new(Some(0.1));
    run.allow_only(1.0, 0.82);
    run.add(0.12);
    assert_eq!(
        run.over().as_deref(),
        Some("max_cost_usd reached: this run cost $0.1200 of $0.10")
    );
}
