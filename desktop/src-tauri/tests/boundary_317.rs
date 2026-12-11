//! The webview boundary, as audited for #317: which commands exist, what the page may load or navigate
//! to, which plugins are linked, and what the packaging overlay may not turn on. These read the real
//! config files, so loosening one of them has to be done here too.

use std::collections::BTreeSet;

use busfactory_desktop_lib::allowed_navigation;
use busfactory_desktop_lib::controls::find_cli;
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

/// The host starts whatever `find_cli` returns, so a directory anyone can write to is not searched.
#[test]
fn the_command_is_not_taken_from_a_directory_others_can_write() {
    use std::os::unix::fs::PermissionsExt;
    let mode = |p: &std::path::Path, m| {
        std::fs::set_permissions(p, std::fs::Permissions::from_mode(m)).unwrap()
    };
    let tmp = tempfile::tempdir().unwrap();
    let (open, safe) = (tmp.path().join("open"), tmp.path().join("safe"));
    for dir in [&open, &safe] {
        std::fs::create_dir(dir).unwrap();
        std::fs::write(dir.join("busfactory"), "#!/bin/sh\n").unwrap();
        mode(&dir.join("busfactory"), 0o755);
    }
    mode(&open, 0o777);
    mode(&safe, 0o755);
    assert!(find_cli(Some(open.clone()), None).is_err());
    assert_eq!(
        find_cli(Some(open), Some(safe.clone().into_os_string())),
        Ok(safe.join("busfactory"))
    );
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

/// The macOS archive release.yml makes is a package too, so it carries the notices, and the
/// busfactory-gui formula installs them (#525).
#[test]
fn the_macos_release_archive_ships_the_notices() {
    let release = include_str!("../../../.github/workflows/release.yml");
    let start = release.find("\n  desktop:\n").expect("a desktop job");
    let end = release.find("\n  package:\n").expect("a package job");
    let job = &release[start..end];
    let installed = job.find("(cd desktop && npm ci)").expect("npm ci");
    let written = job
        .find(
            "node tools/desktop/notices.mjs aarch64-apple-darwin > desktop/THIRD-PARTY-NOTICES.txt",
        )
        .expect("the desktop job never writes the notices");
    assert!(written > installed, "the notices need node_modules");
    assert!(
        job.lines()
            .any(|l| l.trim().starts_with("cp ") && l.contains("desktop/THIRD-PARTY-NOTICES.txt")),
        "the notices are not copied into the archive"
    );
    assert!(
        job.contains(r#"tar tzf "$name.tar.gz" | grep -qx "$name/THIRD-PARTY-NOTICES.txt""#),
        "nothing checks the archive holds the notices"
    );
    // The archive also holds the busfactory command, which links crates the app does not.
    assert!(
        job.contains("node tools/desktop/notices.mjs aarch64-apple-darwin . >> desktop/THIRD-PARTY-NOTICES.txt"),
        "the command's crates are not in the notices"
    );
    let formula = include_str!("../../../packaging/homebrew/busfactory-gui.rb.in");
    assert!(formula.contains(r#"doc.install "THIRD-PARTY-NOTICES.txt""#));
}

/// VERIFY-MACOS.md runs the plain release build and people install the package, so both have to be
/// the same app. The names live in the base config only.
#[test]
fn the_plain_build_and_the_package_are_the_same_app() {
    let text = include_str!("../tauri.conf.json");
    let base = json(text);
    assert_eq!(base["productName"], "busfactory Desktop");
    assert_eq!(base["identifier"], "org.devshell.busfactory.desktop");
    assert_eq!(base["mainBinaryName"], "busfactory-desktop");
    assert_eq!(base["app"]["windows"][0]["title"], "busfactory Desktop");
    assert!(include_str!("../../index.html").contains("<title>busfactory Desktop</title>"));
    assert!(!text.contains("spike"));
    let overlay = json(include_str!("../tauri.bundle.conf.json"));
    assert!(overlay.get("productName").is_none() && overlay.get("identifier").is_none());
}
