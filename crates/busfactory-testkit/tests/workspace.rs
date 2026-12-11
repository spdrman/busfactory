//! Build-time facts about the workspace: dependency direction and `forbid(unsafe_code)`.

use std::collections::BTreeSet;
use std::path::PathBuf;
use std::process::Command;

use serde_json::Value;

fn root() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../..")
}

/// Normal (non-dev, non-build) dependency closure of `name`, by package name, for every target.
///
/// This is `cargo tree`, not `cargo metadata`: metadata's resolve lists a crate's optional
/// dependencies whether or not a feature turns them on (`ratatui` 0.30 shows `ratatui-termwiz`
/// and `ratatui-termina` that way, and neither is ever compiled), so a guard built on it blames
/// crates for code that is not in the build. `cargo tree` prints what the feature set links.
fn closure(name: &str) -> BTreeSet<String> {
    let out = Command::new(env!("CARGO"))
        .args([
            "tree", "--locked", "--target", "all", "-e", "normal", "--prefix", "none", "-f", "{p}",
            "-p", name,
        ])
        .current_dir(root())
        .output()
        .expect("run cargo tree");
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    let text = String::from_utf8(out.stdout).expect("cargo tree is utf-8");
    // The first line is `name` itself; every other line is `name vX.Y.Z [(path)] [(*)]`.
    text.lines()
        .skip(1)
        .filter_map(|l| l.split_whitespace().next())
        .map(str::to_owned)
        .collect()
}

#[test]
fn core_never_sees_ratatui_or_a_concrete_provider() {
    let deps = closure("busfactory-core");
    for banned in [
        "ratatui",
        "crossterm",
        "busfactory-tui",
        "busfactory-provider-anthropic",
        "busfactory-provider-openai",
        "busfactory-provider-gemini",
        "busfactory-provider-http",
        "reqwest",
    ] {
        assert!(
            !deps.contains(banned),
            "busfactory-core depends on {banned}"
        );
    }
    let providers: Vec<_> = deps
        .iter()
        .filter(|d| d.starts_with("busfactory-provider-"))
        .collect();
    assert!(
        providers.is_empty(),
        "busfactory-core depends on provider crates {providers:?}"
    );
}

#[test]
fn provider_crate_has_no_network_crates() {
    // Not socket2 or mio: tokio has its `net` feature on workspace-wide because reqwest needs it,
    // and cargo metadata shows that feature set to every crate that depends on tokio.
    let deps = closure("busfactory-provider");
    for banned in [
        "reqwest",
        "hyper",
        "h2",
        "ureq",
        "isahc",
        "surf",
        "curl",
        "native-tls",
        "rustls",
        "openssl",
    ] {
        assert!(
            !deps.contains(banned),
            "busfactory-provider depends on {banned}"
        );
    }
}

#[test]
fn tui_never_sees_reqwest_or_a_provider_crate() {
    let deps = closure("busfactory-tui");
    for banned in [
        "reqwest",
        "busfactory-provider-anthropic",
        "busfactory-provider-openai",
        "busfactory-provider-gemini",
        "busfactory-provider-http",
    ] {
        assert!(!deps.contains(banned), "busfactory-tui depends on {banned}");
    }
}

/// TLS is rustls with ring (docs/BUILD.md): no OpenSSL and no platform TLS stack. `schannel` and
/// `security-framework` stay allowed, because rustls-native-certs reads the system's root
/// certificates through them; they do no TLS.
#[test]
fn provider_crates_use_rustls_and_never_openssl() {
    for krate in [
        "busfactory-provider-anthropic",
        "busfactory-provider-openai",
        "busfactory-provider-gemini",
        "busfactory-provider-http",
        "busfactory-otel",
    ] {
        let deps = closure(krate);
        assert!(
            deps.contains("rustls") && deps.contains("reqwest"),
            "{krate} lost its TLS stack"
        );
        for banned in [
            "openssl",
            "openssl-sys",
            "openssl-src",
            "native-tls",
            "hyper-tls",
        ] {
            assert!(!deps.contains(banned), "{krate} depends on {banned}");
        }
    }
}

#[test]
fn only_the_provider_http_crates_open_sockets() {
    for krate in [
        "busfactory-core",
        "busfactory-graph",
        "busfactory-tui",
        "busfactory-provider",
        "busfactory-mcp",
        "busfactory-trace",
    ] {
        let deps = closure(krate);
        for banned in ["reqwest", "hyper", "h2", "rustls"] {
            assert!(!deps.contains(banned), "{krate} depends on {banned}");
        }
    }
}

/// D-13: rmcp comes in with `server`, `macros` and `transport-io` only. Anything that opens a
/// socket, draws a terminal or talks to a provider stays out of the crate that serves MCP, and
/// `busfactory-mcp` sits on `busfactory-core` and nothing above it.
#[test]
fn mcp_crate_never_sees_a_transport_or_ui_crate() {
    let deps = closure("busfactory-mcp");
    assert!(
        deps.contains("rmcp") && deps.contains("busfactory-core"),
        "busfactory-mcp lost its parts"
    );
    for banned in [
        "reqwest",
        "hyper",
        "h2",
        "rustls",
        "ratatui",
        "crossterm",
        "busfactory-tui",
        "busfactory",
    ] {
        assert!(!deps.contains(banned), "busfactory-mcp depends on {banned}");
    }
    let providers: Vec<_> = deps
        .iter()
        .filter(|d| d.starts_with("busfactory-provider-"))
        .collect();
    assert!(
        providers.is_empty(),
        "busfactory-mcp depends on provider crates {providers:?}"
    );
}

#[test]
fn graph_has_no_workspace_deps() {
    let deps: Vec<_> = closure("busfactory-graph")
        .into_iter()
        .filter(|d| d.starts_with("busfactory"))
        .collect();
    assert!(deps.is_empty(), "busfactory-graph depends on {deps:?}");
}

#[test]
fn every_crate_forbids_unsafe_code() {
    let (mut checked, mut crates) = (0, 0);
    for entry in std::fs::read_dir(root().join("crates")).unwrap() {
        let dir = entry.unwrap().path();
        crates += 1;
        for file in ["src/lib.rs", "src/main.rs"] {
            let path = dir.join(file);
            if path.exists() {
                let src = std::fs::read_to_string(&path).unwrap();
                assert!(
                    src.lines().any(|l| l.trim() == "#![forbid(unsafe_code)]"),
                    "{} lacks #![forbid(unsafe_code)]",
                    path.display()
                );
                checked += 1;
            }
        }
    }
    // Every directory under crates/ is a crate, busfactory-graph-causl (outside the workspace) included.
    assert_eq!(checked, crates, "expected one root file per crate");
}

#[test]
fn msrv_is_pinned_to_1_89() {
    let toolchain = std::fs::read_to_string(root().join("rust-toolchain.toml")).unwrap();
    assert!(toolchain.contains("channel = \"1.89\""));
    let manifest = std::fs::read_to_string(root().join("Cargo.toml")).unwrap();
    assert!(manifest.contains("rust-version = \"1.89\""));
}

#[test]
fn tui_is_on_ratatui_030_and_crossterm_029() {
    let out = Command::new(env!("CARGO"))
        .args(["metadata", "--format-version", "1", "--locked"])
        .current_dir(root())
        .output()
        .expect("run cargo metadata");
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    let meta: Value = serde_json::from_slice(&out.stdout).expect("metadata json");
    let versions = |name: &str| -> Vec<String> {
        meta["packages"]
            .as_array()
            .unwrap()
            .iter()
            .filter(|p| p["name"] == name)
            .map(|p| p["version"].as_str().unwrap().to_string())
            .collect()
    };
    for (name, line) in [("ratatui", "0.30."), ("crossterm", "0.29.")] {
        let got = versions(name);
        assert_eq!(
            got.len(),
            1,
            "{name} must appear once in Cargo.lock, got {got:?}"
        );
        assert!(
            got[0].starts_with(line),
            "{name} is {}, want {line}x",
            got[0]
        );
    }
}

#[test]
fn rataflow_is_in_the_default_build() {
    for krate in ["busfactory", "busfactory-tui"] {
        assert!(
            closure(krate).contains("rataflow"),
            "{krate} lacks rataflow"
        );
    }
    for krate in ["busfactory-core", "busfactory-graph", "busfactory-provider"] {
        assert!(
            !closure(krate).contains("rataflow"),
            "{krate} sees rataflow"
        );
    }
}

#[test]
fn rataflow_is_a_plain_dependency_of_the_tui() {
    let out = Command::new(env!("CARGO"))
        .args(["metadata", "--format-version", "1", "--locked", "--no-deps"])
        .current_dir(root())
        .output()
        .expect("run cargo metadata");
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    let meta: Value = serde_json::from_slice(&out.stdout).expect("metadata json");
    let mut owners = Vec::new();
    for p in meta["packages"].as_array().unwrap() {
        for d in p["dependencies"].as_array().unwrap() {
            if d["name"] == "rataflow" {
                assert_eq!(
                    d["optional"], false,
                    "{} has an optional rataflow",
                    p["name"]
                );
                owners.push(p["name"].as_str().unwrap().to_owned());
            }
        }
        assert!(
            p["features"]
                .as_object()
                .unwrap()
                .keys()
                .all(|k| k != "flow-diagram"),
            "{} still has the feature",
            p["name"]
        );
    }
    assert_eq!(owners, ["busfactory-tui"], "only the TUI names rataflow");
}

#[test]
fn rataflow_brings_no_layout_or_network_crates() {
    let tui = closure("busfactory-tui");
    let rataflow = closure("rataflow");
    assert!(!rataflow.is_empty(), "rataflow has dependencies");
    for banned in [
        "rust-sugiyama",
        "petgraph",
        "ratzilla",
        "termion",
        "termwiz",
        "serde_json",
    ] {
        assert!(!rataflow.contains(banned), "rataflow pulls in {banned}");
    }
    assert!(tui.contains("rataflow"));
}

/// Issue #181: the 0.2.0 binary panicked on `account add` because the runtime that runs the
/// provider call was built with `enable_time()` only, and every test builds its own runtime with
/// `enable_all()`. So no production runtime may be built without IO.
#[test]
fn no_production_tokio_runtime_is_built_without_io() {
    // (file suffix, reason) for a runtime that really never touches a socket. Empty on purpose:
    // every runtime in the product runs provider or server code.
    let exceptions: &[(&str, &str)] = &[];

    fn sources(dir: &std::path::Path, out: &mut Vec<PathBuf>) {
        for e in std::fs::read_dir(dir).unwrap() {
            let p = e.unwrap().path();
            if p.is_dir() {
                sources(&p, out);
            } else if p.extension().is_some_and(|x| x == "rs") {
                out.push(p);
            }
        }
    }
    let mut files = Vec::new();
    for c in std::fs::read_dir(root().join("crates")).unwrap() {
        let src = c.unwrap().path().join("src");
        if src.is_dir() {
            sources(&src, &mut files);
        }
    }
    let mut bad = Vec::new();
    let mut seen = 0;
    for f in files {
        if f.file_name().is_some_and(|n| n == "tests.rs") {
            continue;
        }
        let text = std::fs::read_to_string(&f).unwrap();
        // Inline unit tests sit at the bottom, in `#[cfg(test)] mod tests`. Other `cfg(test)`
        // items higher up are production files' helpers, so only that module ends the scan.
        let prod = text.split("#[cfg(test)]\nmod ").next().unwrap();
        for (i, _) in prod.match_indices("runtime::Builder::new_") {
            seen += 1;
            let stmt = &prod[i..];
            let stmt = &stmt[..stmt.find(".build(").expect("a Builder is built")];
            let name = f
                .strip_prefix(root().join("crates"))
                .unwrap()
                .to_string_lossy()
                .into_owned();
            let excused = exceptions.iter().any(|(s, _)| name.ends_with(s));
            if !stmt.contains("enable_all()") && !stmt.contains("enable_io()") && !excused {
                let line = prod[..i].matches('\n').count() + 1;
                bad.push(format!("{name}:{line}"));
            }
        }
    }
    assert!(
        seen >= 6,
        "the scan found only {seen} runtime builders; is it looking in the right place?"
    );
    assert!(
        bad.is_empty(),
        "tokio runtimes built without IO (call enable_all): {bad:?}"
    );
}

/// docs/TESTING.md promises one ci.yml job per layer row, so the capability matrix and every
/// provider crate's cassettes have to be named there, not only reached through the workspace job.
#[test]
fn ci_has_the_capability_matrix_job_and_every_provider_crate() {
    let ci = std::fs::read_to_string(root().join(".github/workflows/ci.yml")).expect("read ci.yml");
    let has = |cmd: &str| {
        ci.lines().any(|l| {
            l.trim_start()
                .strip_prefix("- run: ")
                .is_some_and(|c| c == cmd)
        })
    };
    assert!(
        has("cargo test --locked -p busfactory-testkit --test capability_matrix"),
        "ci.yml has no capability-matrix command"
    );
    let provider = ci
        .lines()
        .filter_map(|l| {
            l.trim_start()
                .strip_prefix("- run: cargo test --locked -p busfactory-provider ")
        })
        .next()
        .expect("provider-contract command");
    for krate in [
        "busfactory-provider-http",
        "busfactory-provider-anthropic",
        "busfactory-provider-openai",
        "busfactory-provider-gemini",
    ] {
        assert!(
            provider.split_whitespace().any(|w| w == krate),
            "provider-contract leaves out {krate}"
        );
    }
}

/// `busfactory-graph-causl` sits outside the workspace with its own lock and deny.toml, and takes the
/// test kit as a dev-dependency, so it has to move with the root: ratatui 0.30, no paste, no
/// advisory ignore.
#[test]
fn the_causl_crate_lock_and_deny_follow_the_root() {
    let dir = root().join("crates/busfactory-graph-causl");
    let lock = std::fs::read_to_string(dir.join("Cargo.lock")).expect("read the causl crate lock");
    assert!(
        !lock.contains("name = \"ratatui\"\nversion = \"0.29"),
        "the causl crate lock still pins ratatui 0.29"
    );
    assert!(
        !lock.contains("name = \"crossterm\"\nversion = \"0.28"),
        "the causl crate lock still pins crossterm 0.28"
    );
    assert!(
        !lock.contains("name = \"paste\""),
        "the causl crate lock still has paste"
    );
    let deny =
        std::fs::read_to_string(dir.join("deny.toml")).expect("read the causl crate deny.toml");
    assert!(
        !deny.contains("RUSTSEC-2024-0436"),
        "the causl crate deny.toml still ignores the paste advisory"
    );
}

/// Versions the lock file must not go below, because a RustSec advisory was fixed there (#295):
/// `cargo deny check` found these, the last batch for #457. A lock that falls back (a bare
/// `cargo update` with an old pin, a merge that takes an old side) fails here without the network.
#[test]
fn the_lock_holds_no_version_with_a_known_advisory_fix_missed() {
    let floors = [
        // RUSTSEC-2026-0633, -0634, -0637 to -0640, -0642, -0646 and -0648 (#457)
        ("wasmtime", [36, 0, 24]),
        // RUSTSEC-2026-0592 (Url::origin stack overflow on nested blob: URLs)
        ("url", [2, 5, 9]),
        // RUSTSEC-2026-0649 and -0650 (#457)
        ("serde_json", [1, 0, 157]),
        // not an advisory: 0.2.18 and older are yanked, which deny.toml refuses (#457)
        ("pin-project-lite", [0, 2, 19]),
        // not an advisory: 1.0.229 was yanked, and serde_core and serde_derive go with it (#525)
        ("serde", [1, 0, 230]),
    ];
    // Every lock in the tree, not just the workspace's (#424): the crates outside it ship or run too.
    let mut dirs = vec![root()];
    let mut locks = Vec::new();
    while let Some(dir) = dirs.pop() {
        for entry in std::fs::read_dir(dir).expect("read the tree").flatten() {
            let name = entry.file_name().to_string_lossy().into_owned();
            if entry.file_type().expect("file type").is_dir() {
                if !name.starts_with('.') && name != "target" && name != "node_modules" {
                    dirs.push(entry.path());
                }
            } else if name == "Cargo.lock" {
                locks.push(entry.path());
            }
        }
    }
    assert!(locks.len() >= 5, "found only {locks:?}");
    let mut below = Vec::new();
    for path in locks {
        let lock = std::fs::read_to_string(&path).expect("read Cargo.lock");
        let mut name = "";
        for line in lock.lines() {
            if let Some(n) = line.strip_prefix("name = \"") {
                name = n.trim_end_matches('"');
            } else if let Some(v) = line.strip_prefix("version = \"") {
                let Some((_, floor)) = floors.iter().find(|(n, _)| *n == name) else {
                    continue;
                };
                let v = v.trim_end_matches('"');
                let have: Vec<u32> = v
                    .split('.')
                    .map(|p| p.parse().expect("numeric version"))
                    .collect();
                if have.as_slice() < floor.as_slice() {
                    below.push(format!(
                        "{name} {v} in {} is below {floor:?}",
                        path.display()
                    ));
                }
            }
        }
    }
    assert!(
        below.is_empty(),
        "below the lowest version cargo deny accepts: {below:#?}"
    );
}
