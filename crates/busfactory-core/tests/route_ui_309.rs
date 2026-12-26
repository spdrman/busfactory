//! #309: a route file the designer opens and saves keeps its comments and its meaning, the
//! optional stop `model` reaches the plan and the journey, and `[ui]` positions reach neither.

use std::sync::Mutex;

use busfactory_core::driver::discover::discover;
use busfactory_core::route::compile::compile;
use busfactory_core::route::edit::{apply, open, without_ui, write, DraftStop, Position};
use busfactory_core::route::{
    execute, validate, GateCall, GateVerdict, HostError, Route, SaveError, StopHost, StopOutcome,
    EXAMPLES,
};
use busfactory_core::run::ShiftStatus;
use busfactory_core::{DriverName, Redactor};

const FILE: &str = r#"# Fix a bug, then check it.
name = "fix"
description = "Diagnose and fix" # shown in the list

# Looks before it leaps.
[[stop]]
driver = "explore"
prompt = "Diagnose: {{input}}"

# Does the work.
[[stop]]
driver = "general"
prompt = "Fix: {{prev.summary}}" # keep this short
on_fail = "retry:2"

[limits]
max_parallel = 2 # one box
"#;

fn plan(text: &str) -> serde_json::Value {
    let dir = tempfile::tempdir().unwrap();
    let drivers = discover(None, dir.path(), None, &[], &[]).unwrap().drivers;
    let wf = Route::parse("fix", text).unwrap();
    compile(&wf, text, &drivers, &Redactor::new()).unwrap()
}

#[test]
fn saving_what_was_opened_changes_nothing_309() {
    for (name, text) in EXAMPLES.into_iter().chain([("fix", FILE)]) {
        let draft = open(text).unwrap();
        assert_eq!(apply(text, name, &draft).unwrap(), text, "{name}");
    }
}

#[test]
fn an_edit_keeps_every_comment_and_a_second_round_trip_is_the_same_bytes_309() {
    let mut draft = open(FILE).unwrap();
    draft.stops[1].prompt = "Fix it: {{prev.summary}}".into();
    draft.stops[1].model = Some("opus".into());
    draft.limits.as_mut().unwrap().max_parallel = Some(3);
    let once = apply(FILE, "fix", &draft).unwrap();
    for kept in [
        "# Fix a bug, then check it.",
        "# shown in the list",
        "# Looks before it leaps.",
        "# Does the work.",
        "\"Fix it: {{prev.summary}}\" # keep this short",
        "max_parallel = 3 # one box",
        "model = \"opus\"",
    ] {
        assert!(once.contains(kept), "{kept} is gone from:\n{once}");
    }
    let again = apply(&once, "fix", &open(&once).unwrap()).unwrap();
    assert_eq!(again, once);
    assert_eq!(
        Route::parse("fix", &again).unwrap(),
        Route::parse("fix", &once).unwrap()
    );
}

#[test]
fn moving_adding_and_removing_stops_takes_the_comments_with_them_309() {
    let mut draft = open(FILE).unwrap();
    draft.stops[1].prompt = "Fix: {{input}}".into();
    draft.stops[0].prompt = "Check: {{prev.summary}}".into();
    draft.stops.swap(0, 1);
    draft.stops.push(DraftStop {
        driver: "plan".into(),
        prompt: "Write it up: {{prev.summary}}".into(),
        ..Default::default()
    });
    let text = apply(FILE, "fix", &draft).unwrap();
    let wf = Route::parse("fix", &text).unwrap();
    let drivers: Vec<&str> = wf.stops.iter().map(|s| s.driver.as_str()).collect();
    assert_eq!(drivers, ["general", "explore", "plan"], "{text}");
    let at = |needle: &str| {
        text.find(needle)
            .unwrap_or_else(|| panic!("{needle}:\n{text}"))
    };
    assert!(at("# Does the work.") < at("driver = \"general\""));
    assert!(at("driver = \"general\"") < at("# Looks before it leaps."));
    assert!(at("# Looks before it leaps.") < at("driver = \"explore\""));

    draft.stops.remove(1);
    let text = apply(FILE, "fix", &draft).unwrap();
    assert!(!text.contains("# Looks before it leaps."), "{text}");
    assert_eq!(Route::parse("fix", &text).unwrap().stops.len(), 2);
}

#[test]
fn positions_are_kept_in_ui_and_change_neither_the_route_nor_the_plan_hash_309() {
    let mut draft = open(FILE).unwrap();
    draft.stops[0].position = Some(Position { x: 10, y: -4 });
    draft.stops[1].position = Some(Position { x: 300, y: 0 });
    let placed = apply(FILE, "fix", &draft).unwrap();
    assert!(placed.contains("[ui.explore]\nx = 10\ny = -4"), "{placed}");
    assert_eq!(
        open(&placed).unwrap().stops[0].position,
        draft.stops[0].position
    );
    assert_eq!(without_ui(&placed), FILE);
    assert_eq!(
        Route::parse("fix", &placed).unwrap(),
        Route::parse("fix", FILE).unwrap()
    );
    assert_eq!(plan(&placed)["plan_hash"], plan(FILE)["plan_hash"]);

    // A stop that goes takes its position, and clearing them all removes the table.
    draft.stops.remove(1);
    assert!(!apply(&placed, "fix", &draft)
        .unwrap()
        .contains("ui.general"));
    draft.stops[0].position = None;
    assert!(!apply(&placed, "fix", &draft).unwrap().contains("[ui"));
}

#[test]
fn a_new_file_from_nothing_validates_309() {
    let mut draft = open(FILE).unwrap();
    draft.stops.iter_mut().for_each(|s| s.origin = None);
    draft.limits = None;
    let text = apply("", "copy", &draft).unwrap();
    assert!(text.starts_with("name = \"copy\""), "{text}");
    let roster = ["explore", "general"].map(|n| DriverName::new(n).unwrap());
    assert!(validate(&text, "copy", &roster).ok, "{text}");
}

#[test]
fn a_stop_model_is_in_the_plan_only_when_set_309() {
    assert!(plan(FILE)["stops"][0].get("model").is_none());
    let with = FILE.replace(
        "driver = \"explore\"",
        "driver = \"explore\"\nmodel = \"haiku\"",
    );
    assert_eq!(plan(&with)["stops"][0]["model"], "haiku");
    assert_ne!(plan(&with)["plan_hash"], plan(FILE)["plan_hash"]);
    for bad in ["--yolo", "inherit", "a b", ""] {
        let text = FILE.replace(
            "driver = \"explore\"",
            &format!("driver = \"explore\"\nmodel = \"{bad}\""),
        );
        let why = Route::parse("fix", &text).unwrap_err().to_string();
        assert!(why.starts_with("stop 1: model"), "{bad:?}: {why}");
    }
}

#[derive(Default)]
struct Models(Mutex<Vec<Option<String>>>);

#[async_trait::async_trait]
impl StopHost for Models {
    async fn run(
        &self,
        _: &DriverName,
        model: Option<&str>,
        _: String,
    ) -> Result<StopOutcome, HostError> {
        self.0.lock().unwrap().push(model.map(str::to_owned));
        Ok(StopOutcome {
            status: ShiftStatus::Completed,
            summary: "done".into(),
            wrapped: "done".into(),
            error: None,
            cost_usd: None,
        })
    }

    async fn gate(&self, _: &str, _: &GateCall<'_>) -> Result<GateVerdict, HostError> {
        Ok(GateVerdict::Pass)
    }
}

#[tokio::test]
async fn the_chain_runner_starts_each_stop_on_its_model_309() {
    let text = FILE
        .replace(
            "driver = \"general\"",
            "driver = \"general\"\nmodel = \"opus\"",
        )
        .replace("[limits]\nmax_parallel = 2 # one box\n", "");
    let host = Models::default();
    execute(&Route::parse("fix", &text).unwrap(), "x", &host).await;
    assert_eq!(*host.0.lock().unwrap(), [None, Some("opus".to_owned())]);
}

#[test]
fn writing_never_replaces_a_file_that_was_not_the_one_opened_309() {
    let dir = tempfile::tempdir().unwrap();
    let roster = ["explore", "general"].map(|n| DriverName::new(n).unwrap());
    let revision = write(dir.path(), "fix", FILE, None, &roster).unwrap();
    assert_eq!(
        std::fs::read_to_string(dir.path().join("fix.toml")).unwrap(),
        FILE
    );
    assert!(matches!(
        write(dir.path(), "fix", FILE, None, &roster),
        Err(SaveError::Exists(_))
    ));
    let edited = FILE.replace("Diagnose and fix", "Changed by hand");
    std::fs::write(dir.path().join("fix.toml"), &edited).unwrap();
    assert_eq!(
        write(dir.path(), "fix", FILE, Some(&revision), &roster),
        Err(SaveError::Changed("fix".into()))
    );
    assert_eq!(
        std::fs::read_to_string(dir.path().join("fix.toml")).unwrap(),
        edited
    );
    assert!(matches!(
        write(dir.path(), "../x", FILE, None, &roster),
        Err(SaveError::Name(_))
    ));
}
