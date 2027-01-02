use busfactory_depot::cli::DepotCli;
use busfactory_depot::commands::{queue_lines, series_lines};
use busfactory_depot::fleet_report;
use busfactory_depot_core::api::{BusesResponse, FleetStatus, QueueBlock, QueueResponse};
use busfactory_depot_core::client::DepotClient;
use busfactory_depot_core::fake_client::FakeClient;
use busfactory_depot_core::stats::{Load, Rate, State};
use clap::Parser;

fn load(state: State) -> Load {
    Load {
        state,
        clear_ms: Some(1_800_000),
        queued: 12,
        waiting_for_room: 9,
        waiting_by_rule: 3,
        running: 4,
        accepted_per_hour: Rate {
            events: 30,
            window_ms: 900_000,
            per_hour: Some(120.0),
        },
        finished_per_hour: Rate {
            events: 22,
            window_ms: 900_000,
            per_hour: Some(88.0),
        },
        service_rate_per_hour: Some(90.0),
        offered_load: Some(1.33),
        ..Load::default()
    }
}

fn fleet_load() -> Load {
    let mut fleet = load(State::Overloaded);
    fleet.queues.insert("default".into(), load(State::Ok));
    fleet.queues.insert("bench".into(), load(State::Held));
    fleet
}

fn block(name: &str) -> QueueBlock {
    serde_json::from_value(serde_json::json!({
        "name": name,
        "priority": 0,
        "queued": 3,
        "running": 1,
    }))
    .unwrap()
}

fn queue_reply(load: Option<Load>, blocks: &[&str]) -> QueueResponse {
    QueueResponse {
        queued: 12,
        outstanding: 4,
        accepted_limit: 100,
        per_project_limit: 50,
        load,
        queues: blocks.iter().map(|name| block(name)).collect(),
        ..QueueResponse::default()
    }
}

fn fleet_reply(load: Option<Load>) -> FleetStatus {
    FleetStatus {
        load,
        ..FleetStatus::default()
    }
}

fn report_lines_and_json(load: Option<Load>) -> (String, serde_json::Value) {
    let report = fleet_report::build(
        1_000_000,
        &BusesResponse::default(),
        &queue_reply(load.clone(), &[]),
        &fleet_reply(load),
        None,
        &[],
    );
    (
        report.lines().join("\n"),
        serde_json::to_value(&report).unwrap(),
    )
}

#[test]
fn the_load_block_is_the_same_bytes_in_status_queue_and_report_994() {
    let load = fleet_load();
    let block = load.render();

    let status = fleet_reply(Some(load.clone())).render();
    let queue = queue_lines(&queue_reply(Some(load.clone()), &[])).join("\n");
    let (report, report_json) = report_lines_and_json(Some(load.clone()));
    for (command, text) in [("status", &status), ("queue", &queue), ("report", &report)] {
        assert!(
            text.contains(&block),
            "{command} does not print the block:\n{text}"
        );
    }

    let expected = serde_json::to_value(&load).unwrap();
    assert_eq!(
        serde_json::to_value(fleet_reply(Some(load.clone()))).unwrap()["load"],
        expected
    );
    assert_eq!(
        serde_json::to_value(queue_reply(Some(load), &[])).unwrap()["load"],
        expected
    );
    assert_eq!(report_json["load"], expected);
}

#[test]
fn queue_prints_the_load_after_the_totals_and_keeps_the_first_line_994() {
    let with = queue_lines(&queue_reply(Some(fleet_load()), &[]));
    let without = queue_lines(&queue_reply(None, &[]));
    assert_eq!(with[0], without[0]);
    assert_eq!(with[1], fleet_load().render().lines().next().unwrap());
}

#[test]
fn each_queue_block_prints_its_own_load_994() {
    let text = queue_lines(&queue_reply(Some(fleet_load()), &["default", "bench"]));
    let at = |name: &str| {
        text.iter()
            .position(|line| line.starts_with(&format!("queue {name} ")))
            .unwrap_or_else(|| panic!("no block for {name}:\n{}", text.join("\n")))
    };
    for (name, state) in [("default", State::Ok), ("bench", State::Held)] {
        let mine: Vec<String> = load(state)
            .render()
            .lines()
            .map(|line| format!("  {line}"))
            .collect();
        let from = at(name) + 1;
        assert_eq!(text.get(from..from + mine.len()), Some(&mine[..]), "{name}");
    }
}

#[test]
fn with_no_load_every_command_prints_todays_layout_994() {
    let queue = queue_lines(&queue_reply(None, &["default", "bench"])).join("\n");
    assert!(
        !queue.contains("clears in") && !queue.contains("offered load"),
        "{queue}"
    );
    assert!(
        queue.starts_with("12 queued, 4 running or starting"),
        "{queue}"
    );

    let status = fleet_reply(None).render();
    assert!(status.starts_with("queue "), "{status}");
    assert!(!status.contains("accepted"), "{status}");

    let (report, json) = report_lines_and_json(None);
    assert!(!report.contains("accepted"), "{report}");
    assert!(json.get("load").is_none(), "{json}");
}

#[test]
fn series_prints_one_row_per_point_and_the_window_is_checked_994() {
    let fleet = FakeClient::default();
    let runtime = tokio::runtime::Builder::new_current_thread()
        .build()
        .unwrap();
    for (window, rows) in [("1h", 60), ("6h", 72), ("24h", 96)] {
        let reply = runtime.block_on(fleet.series(window, None)).unwrap();
        assert_eq!(reply.points.len(), rows);
        let lines = series_lines(&reply);
        assert_eq!(
            lines.len(),
            rows + 1,
            "a header and a row per point: {window}"
        );
    }
    assert!(DepotCli::try_parse_from(["depot", "status", "--series", "6h"]).is_ok());
    assert!(DepotCli::try_parse_from(["depot", "status", "--series", "2h"]).is_err());
}

#[test]
fn the_fake_fleet_sends_no_load_as_an_older_coordinator_994() {
    let fleet = FakeClient::default();
    fleet.set_load(fleet_load());
    let runtime = tokio::runtime::Builder::new_current_thread()
        .build()
        .unwrap();
    assert!(runtime.block_on(fleet.queue()).unwrap().load.is_some());
    fleet.older_coordinator();
    assert!(runtime.block_on(fleet.queue()).unwrap().load.is_none());
    assert!(runtime
        .block_on(fleet.fleet_status())
        .unwrap()
        .load
        .is_none());
}

#[derive(serde::Deserialize)]
#[serde(deny_unknown_fields)]
#[allow(dead_code)]
struct StrictRc3Report {
    schema: serde::de::IgnoredAny,
    observed_at_ms: serde::de::IgnoredAny,
    buses: serde::de::IgnoredAny,
    passes: serde::de::IgnoredAny,
    queue: serde::de::IgnoredAny,
    waits: serde::de::IgnoredAny,
    leftovers: serde::de::IgnoredAny,
    pending_removals: serde::de::IgnoredAny,
    passengers: serde::de::IgnoredAny,
    flags: serde::de::IgnoredAny,
    unavailable: serde::de::IgnoredAny,
    #[serde(default)]
    estimates: Option<serde::de::IgnoredAny>,
}

#[test]
fn a_strict_rc3_report_parser_reads_a_report_with_no_load_and_load_is_the_only_new_key_994() {
    let (_, without) = report_lines_and_json(None);
    serde_json::from_value::<StrictRc3Report>(without.clone()).unwrap();

    let (_, with) = report_lines_and_json(Some(fleet_load()));
    let mut added = with.as_object().unwrap().clone();
    for key in without.as_object().unwrap().keys() {
        added.remove(key);
    }
    assert_eq!(added.keys().collect::<Vec<_>>(), ["load"]);
    let back: fleet_report::FleetReport = serde_json::from_value(with).unwrap();
    assert_eq!(back.load, Some(fleet_load()));
}
