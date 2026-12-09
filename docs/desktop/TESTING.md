# Testing the desktop app

I test the desktop app in three layers (decided on #313). Everything below runs in containers, nothing talks to a provider, and nothing needs a key.

| Layer | What it covers | Where |
|---|---|---|
| Replayed specs | The real React app in WebKit. Tauri's IPC is answered from `desktop/e2e/recordings/session.json`. | `desktop/e2e/*-313.spec.ts`, Playwright image |
| Real shell | The built app under `tauri-driver` and WebKitGTK: it starts, reads runs, and the webview reaches nothing but its granted commands. | `desktop/e2e/shell/`, Linux container |
| Parity | One run read the way the TUI reads it and the way the desktop reads it. | `crates/busfactory/tests/tui_desktop_parity_313.rs` |

The replayed specs are named `*-313.spec.ts`: `inspect`, `author`, `keyboard` and `reconnect`, plus
`exit-gate` (author, launch, watch, approve, cancel and reopen), `replay` (the Replay and Compare
workspace) and `diagnostics`. The real shell layer drives the same exit gate (`exit_gate_313`) through
the real host, the `busfactory` built from the same tree and the installed Codex extension, with a
stand-in CLI that plays a recorded stream. Its `busfactory` on `PATH` only adds the scripted model
that stands in for the lead of a workflow run.

**Build `shared-ui` first, and read the counts.** The desktop's tests import it from its `dist`. Without
that build some files fail to load or, as on one amd64 run, nothing is loaded at all, and a summary
with fewer files than the folder holds is not a pass.

## Running them

From the repository root, inside the matching container:

```
# replayed specs (mcr.microsoft.com/playwright:v1.61.1-noble)
(cd shared-ui && npm ci && npm run build) && cd desktop && npm ci && npx playwright test -c e2e/playwright.config.ts

# type check of the specs
npx tsc -p e2e --noEmit

# real shell (image from desktop/Dockerfile.linux, then desktop/e2e/shell/Dockerfile on top of it)
docker build -f desktop/Dockerfile.linux -t busfactory-desktop-linux desktop
docker build -t busfactory-desktop-driver desktop/e2e/shell
docker run --rm -v "$PWD":/src -w /src busfactory-desktop-driver sh desktop/e2e/shell/run.sh

# parity
cargo test -p busfactory --locked --test tui_desktop_parity_313
```

On the Mac a Playwright run goes through the workspace lock, never bare. Only the specs a change touches are run.

## When the recordings drift

`desktop/src-tauri/tests/recordings_313.rs` produces the recordings by asking the host itself and fails when the checked in file differs. After an intended change to a reply, rewrite the file and read the diff:

```
cd desktop/src-tauri && BF_RECORD=1 cargo test --locked --test recordings_313
```

The recorder makes these runs: the fixture replay, a run with delegations, a denied run, a cancelled run (the killed capture with its end status reworded, since no capture ends in a cancel) and a run that grows in three steps. A spec that asks for something nobody recorded fails.

## What a person still checks on macOS, per release candidate

There is no WebDriver for WKWebView, so the shell layer is Linux only. The Mac steps are in
[VERIFY-MACOS.md](VERIFY-MACOS.md). For 0.3.0 they were waived (2026-12-08) and not run.

## Not covered yet

- A run launched through a real, signed-in provider CLI. That stays a manual, opt-in smoke check and is never part of a default run.
