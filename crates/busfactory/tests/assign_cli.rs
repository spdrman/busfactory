//! B2.1 from the command line: `--driver`, `@driver-<name>` and the limits in the environment.

mod common;

use std::fs;

use busfactory_testkit::xdg_temp;
use common::{busfactory, command, ndjson, stderr};

#[test]
fn an_unknown_driver_exits_3() {
    let home = xdg_temp();
    let out = busfactory(home.path(), &["run", "--driver", "nope", "hi"]);
    assert_eq!(out.status.code(), Some(3), "{}", stderr(&out));
    assert!(
        stderr(&out).contains("no driver named nope"),
        "{}",
        stderr(&out)
    );

    let out = busfactory(home.path(), &["run", "@driver-nope look at this"]);
    assert_eq!(out.status.code(), Some(3), "{}", stderr(&out));
    assert!(
        stderr(&out).contains("no driver named nope"),
        "{}",
        stderr(&out)
    );
}

#[test]
fn a_mention_with_nothing_to_do_is_a_usage_error() {
    let home = xdg_temp();
    let out = busfactory(home.path(), &["run", "@driver-explore"]);
    assert_eq!(out.status.code(), Some(2), "{}", stderr(&out));
}

#[test]
fn a_mention_assigns_and_the_lead_answers_with_the_result_in_hand() {
    let home = xdg_temp();
    let script = home.path().join("s.ron");
    // The scripted fake is shared: the child takes the first turn, the lead the second.
    fs::write(
        &script,
        r#"[Text("the child report"), Stop(EndTurn), Text("all done")]"#,
    )
    .unwrap();
    let out = command(home.path())
        .args(["run", "--json", "--script"])
        .arg(&script)
        .arg("@driver-explore map the repo")
        .output()
        .unwrap();
    assert!(out.status.success(), "{}", stderr(&out));

    let lines = ndjson(&out);
    let drivers: Vec<&str> = lines
        .iter()
        .filter(|l| l["type"] == "ShiftStarted")
        .map(|l| l["driver"].as_str().unwrap())
        .collect();
    assert_eq!(drivers, ["lead", "explore"]);
    let done: Vec<(&str, &str)> = lines
        .iter()
        .filter(|l| l["type"] == "ShiftFinished")
        .map(|l| {
            (
                l["status"].as_str().unwrap(),
                l["summary"].as_str().unwrap(),
            )
        })
        .collect();
    assert_eq!(
        done,
        [("completed", "the child report"), ("completed", "all done")]
    );
    // The lead called `assign_driver`, once, and got the child's report back as its result.
    let req = lines
        .iter()
        .find(|l| l["type"] == "ToolCallRequested")
        .unwrap();
    assert_eq!(req["call"]["name"], "assign_driver");
    assert_eq!(req["call"]["input"]["driver"], "explore");
    assert_eq!(req["call"]["input"]["prompt"], "map the repo");
    assert_eq!(lines.last().unwrap()["exit_code"], 0);
}

#[test]
fn driver_submits_its_initial_prompt() {
    let home = xdg_temp();
    let drivers = home.path().join("proj/.busfactory/drivers");
    fs::create_dir_all(&drivers).unwrap();
    fs::write(
        drivers.join("greeter.md"),
        "---\nname: greeter\ndescription: Greets.\ninitial_prompt: say hello to the user\n---\nGreet.\n",
    )
    .unwrap();
    let script = home.path().join("s.ron");
    fs::write(
        &script,
        r#"[MatchPrompt(contains: "say hello to the user", then: [Text("matched"), Stop(EndTurn)]), Text("unmatched")]"#,
    )
    .unwrap();
    // No prompt on the command line: the definition's is sent.
    let out = command(home.path())
        .args(["run", "--json", "--driver", "greeter", "--script"])
        .arg(&script)
        .output()
        .unwrap();
    assert!(out.status.success(), "{}", stderr(&out));
    let lines = ndjson(&out);
    let done = lines.iter().find(|l| l["type"] == "ShiftFinished").unwrap();
    assert_eq!(done["summary"], "matched");

    // Without `--driver` it is not sent, and an empty prompt is still a usage error.
    let out = command(home.path())
        .args(["run", "--json", "--script"])
        .arg(&script)
        .output()
        .unwrap();
    assert_eq!(out.status.code(), Some(2), "{}", stderr(&out));
}

#[test]
fn a_prompt_on_the_command_line_follows_the_initial_prompt() {
    let home = xdg_temp();
    let drivers = home.path().join("proj/.busfactory/drivers");
    fs::create_dir_all(&drivers).unwrap();
    fs::write(
        drivers.join("greeter.md"),
        "---\nname: greeter\ndescription: Greets.\ninitial_prompt: say hello to the user\n---\nGreet.\n",
    )
    .unwrap();
    let script = home.path().join("s.ron");
    fs::write(
        &script,
        r#"[MatchPrompt(contains: "say hello to the user\n\nand be brief", then: [Text("both"), Stop(EndTurn)]), Text("neither")]"#,
    )
    .unwrap();
    let out = command(home.path())
        .args(["run", "--json", "--driver", "greeter", "--script"])
        .arg(&script)
        .arg("and be brief")
        .output()
        .unwrap();
    assert!(out.status.success(), "{}", stderr(&out));
    let done = ndjson(&out)
        .into_iter()
        .find(|l| l["type"] == "ShiftFinished")
        .unwrap();
    assert_eq!(done["summary"], "both");
}

#[test]
fn a_limit_in_the_environment_has_to_be_a_number() {
    let home = xdg_temp();
    for var in [
        "BUSFACTORY_MAX_SPAWN_DEPTH",
        "BUSFACTORY_MAX_CONCURRENT_SHIFTS",
    ] {
        let out = command(home.path())
            .env(var, "lots")
            .args(["run", "--driver", "explore", "hi"])
            .output()
            .unwrap();
        assert_eq!(out.status.code(), Some(2), "{var}: {}", stderr(&out));
        assert!(stderr(&out).contains(var), "{}", stderr(&out));
    }
}

#[test]
fn a_depth_of_zero_takes_assign_away_from_the_lead() {
    let home = xdg_temp();
    let script = home.path().join("s.ron");
    fs::write(&script, r#"[Text("on my own")]"#).unwrap();
    let out = command(home.path())
        .env("BUSFACTORY_MAX_SPAWN_DEPTH", "0")
        .args(["run", "--json", "--script"])
        .arg(&script)
        .arg("hi")
        .output()
        .unwrap();
    assert!(out.status.success(), "{}", stderr(&out));
    let done = ndjson(&out)
        .into_iter()
        .find(|l| l["type"] == "ShiftFinished")
        .unwrap();
    assert_eq!(done["summary"], "on my own");
}
