//! The webview boundary, as audited for #317: which commands exist, what the page may load or navigate
//! to, which plugins are linked, and what the packaging overlay may not turn on. These read the real
//! config files, so loosening one of them has to be done here too.

use std::collections::BTreeSet;

use aibus_desktop_lib::allowed_navigation;
use serde_json::Value;
use tauri::Url;

fn json(text: &str) -> Value {
    serde_json::from_str(text).expect("valid json")
}

#[test]
fn capability_grants_exactly_the_listed_commands_and_nothing_from_tauri_or_a_plugin() {
    let build = include_str!("../build.rs");
    let list = build
        .split_once("commands(&[")
        .and_then(|(_, rest)| rest.split_once(']'))
        .expect("build.rs lists the commands")
        .0;
    let commands: BTreeSet<String> = list
        .split('"')
        .skip(1)
        .step_by(2)
        .map(|c| format!("allow-{}", c.replace('_', "-")))
        .collect();
    let capability = json(include_str!("../capabilities/default.json"));
    let granted: BTreeSet<String> = capability["permissions"]
        .as_array()
        .expect("permissions")
        .iter()
        .map(|p| {
            p.as_str()
                .expect("a plain permission, no scoped object")
                .into()
        })
        .collect();
    assert_eq!(granted, commands);
    assert_eq!(capability["windows"], serde_json::json!(["main"]));
    assert!(
        capability.get("remote").is_none(),
        "no remote origin gets IPC"
    );
    assert_eq!(
        std::fs::read_dir(concat!(env!("CARGO_MANIFEST_DIR"), "/capabilities"))
            .unwrap()
            .count(),
        1,
        "a second capability file would be granted without being read here"
    );
}

#[test]
fn no_tauri_plugin_is_linked_on_either_side() {
    assert!(!include_str!("../Cargo.lock").contains("name = \"tauri-plugin-"));
    assert!(!include_str!("../../package-lock.json").contains("@tauri-apps/plugin-"));
}

#[test]
fn csp_allows_only_the_apps_own_content() {
    let conf = json(include_str!("../tauri.conf.json"));
    let csp = conf["app"]["security"]["csp"].as_str().expect("a csp");
    let directive = |name: &str| {
        csp.split(';')
            .map(str::trim)
            .find_map(|d| d.strip_prefix(name)?.strip_prefix(' '))
            .unwrap_or_else(|| panic!("{name} is not set"))
    };
    assert_eq!(directive("default-src"), "'self'");
    assert_eq!(directive("script-src"), "'self'");
    assert_eq!(directive("connect-src"), "'self' ipc: http://ipc.localhost");
    // None of the last three falls back to default-src.
    for name in ["object-src", "base-uri", "frame-ancestors", "form-action"] {
        assert_eq!(directive(name), "'none'", "{name}");
    }
    assert!(!csp.contains("unsafe-eval") && !csp.contains('*'), "{csp}");
    assert_eq!(conf["app"]["withGlobalTauri"], false);
    assert!(conf["app"]["security"]
        .get("dangerousDisableAssetCspModification")
        .is_none());
}

#[test]
fn the_window_only_navigates_to_the_app_itself() {
    let go = |u: &str, dev| allowed_navigation(&Url::parse(u).unwrap(), dev);
    for app in [
        "tauri://localhost/index.html",
        "http://tauri.localhost/",
        "https://tauri.localhost/",
    ] {
        assert!(go(app, false), "{app}");
    }
    for other in [
        "https://example.com/",
        "http://tauri.localhost.example.com/",
        "http://example.com/tauri.localhost",
        "tauri://example.com/",
        "http://localhost:5173/",
        "file:///etc/passwd",
        "data:text/html,x",
        "javascript:alert(1)",
        "about:blank",
    ] {
        assert!(!go(other, false), "{other}");
    }
    // `tauri dev` serves the page from Vite, and only from there.
    assert!(go("http://localhost:5173/", true));
    assert!(!go("http://localhost:8080/", true));
    assert!(!go("https://example.com/", true));
}

/// What the bridge can put in the webview has no field for a credential or a raw payload.
#[test]
fn no_bridge_dto_has_a_credential_or_payload_field() {
    let dir = concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/../../crates/aibus-bridge/bindings"
    );
    let mut seen = 0;
    for entry in std::fs::read_dir(dir).unwrap() {
        let path = entry.unwrap().path();
        let code: String = std::fs::read_to_string(&path)
            .unwrap()
            .lines()
            .filter(|l| !l.trim_start().starts_with(['/', '*']))
            .collect::<Vec<_>>()
            .join("\n")
            .to_lowercase();
        for word in [
            "token:",
            "secret",
            "password",
            "api_key",
            "apikey",
            "cookie",
            "credential:",
            "authorization",
            "payload",
            "env:",
            "argv",
        ] {
            assert!(!code.contains(word), "{word} in {}", path.display());
        }
        seen += 1;
    }
    assert!(seen > 10, "only {seen} bindings read");
}

#[test]
fn packaging_turns_on_no_updater_or_signing_and_ships_the_notices() {
    let overlay = json(include_str!("../tauri.bundle.conf.json"));
    let bundle = &overlay["bundle"];
    assert_eq!(bundle["active"], true);
    assert_eq!(bundle["license"], "MIT");
    assert!(bundle.get("createUpdaterArtifacts").is_none());
    assert!(overlay.get("plugins").is_none());
    assert!(
        overlay.get("app").is_none(),
        "the overlay must not touch the security config"
    );
    assert!(bundle["macOS"].get("signingIdentity").is_none());
    for files in [
        &bundle["linux"]["deb"]["files"],
        &bundle["linux"]["appimage"]["files"],
    ] {
        assert!(
            files.to_string().contains("THIRD-PARTY-NOTICES.txt"),
            "{files}"
        );
    }
    assert!(bundle["macOS"]["files"]
        .to_string()
        .contains("THIRD-PARTY-NOTICES.txt"));
}
