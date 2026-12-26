#![cfg(unix)]

mod common;

use std::time::Instant;

use busfactory_core::Redactor;
use busfactory_mcp::{Caps, Server, ShiftConfig};
use serde_json::json;

fn argv(dir: &std::path::Path) -> Vec<String> {
    std::fs::read_to_string(dir.join("argv.txt"))
        .unwrap_or_default()
        .lines()
        .map(str::to_owned)
        .collect()
}

#[test]
fn every_tool_that_starts_a_child_hands_it_the_servers_config_818g() {
    let home = busfactory_testkit::xdg_temp();
    let project = home.path().join("proj");
    std::fs::create_dir_all(project.join(".busfactory/routes")).unwrap();
    std::fs::write(
        project.join(".busfactory/routes/ship.toml"),
        "description = \"d\"\n\n[[stop]]\ndriver = \"plan\"\nprompt = \"Plan: {{input}}\"\n",
    )
    .unwrap();
    let config = home.path().join("elsewhere.toml");
    std::fs::write(&config, "").unwrap();
    let mut paths = home.paths.clone();
    paths.config_override = Some(config.clone());
    let fake_dir = home.path().join("fake");
    std::fs::create_dir_all(&fake_dir).unwrap();
    let program = common::fake_busfactory(&fake_dir);
    let mut caps = Caps::new(false, false, true, vec![]).unwrap();
    caps.allow("driver-new").unwrap();
    let server = Server::new(
        caps,
        project,
        &paths,
        Some(home.path().join("home")),
        Redactor::new(),
    )
    .unwrap()
    .with_commands(program.clone())
    .with_runs(ShiftConfig::new(program, 20.0))
    .with_confirm(busfactory_mcp::ConfirmConfig {
        elicit: false,
        ..Default::default()
    });
    let call = |tool: &str, args: serde_json::Value| {
        let reply = server.call(None, tool, args.as_object().cloned(), Instant::now());
        for _ in 0..100 {
            if fake_dir.join("argv.txt").exists() {
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(50));
        }
        (argv(&fake_dir), format!("{reply:?}"))
    };
    for (tool, args) in [
        ("driver_validate", json!({})),
        ("driver_new", json!({ "name": "scout" })),
        (
            "route_run",
            json!({ "name": "ship", "scope": "project", "input": "x" }),
        ),
    ] {
        std::fs::remove_file(fake_dir.join("argv.txt")).ok();
        let (seen, reply) = call(tool, args);
        let at = seen.iter().position(|a| a == "--config");
        assert_eq!(
            at.and_then(|i| seen.get(i + 1)).map(String::as_str),
            Some(config.to_str().unwrap()),
            "{tool}: {seen:?} {reply}"
        );
    }
}
