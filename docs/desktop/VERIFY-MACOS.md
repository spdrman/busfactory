# Verifying the B1.1 desktop spike on macOS

I built and ran the spike on Linux only (docker, under Xvfb). Nobody has built or opened it on a Mac
yet, so everything macOS-specific in [B1.1-go-no-go.md](B1.1-go-no-go.md) is unverified until these
steps are done on the MacBook by the owner... It takes about ten minutes plus the first Rust build.

Nothing here needs a provider login, an API key or the network beyond npm and crates.io. The app only
replays the recorded fixture compiled into it.

## Prerequisites

- Xcode command line tools (`xcode-select --install`). WKWebView ships with macOS, so there is no
  webview package to install.
- Rust 1.90 through rustup. `desktop/src-tauri/rust-toolchain.toml` pins it, so rustup fetches it the
  first time cargo runs in that folder. The repository workspace stays on 1.89.
- Node 22 (or 20+), with npm.

This is a deliberate exception to the "no host toolchain on the Mac" habit: a macOS desktop build
cannot run in a Linux container, so it has to be native. Keep it to this folder.

## Steps

```sh
git fetch origin && git switch feat/310-live-graph   # or main once #310 merges
cd desktop
npm ci                                  # .npmrc sets ignore-scripts, so no install scripts run
npx tsc --noEmit && npx vitest run      # same frontend gates as Linux
(cd ../shared-ui && npm ci && npm run build)
(cd src-tauri && cargo test --locked)   # command list, IPC boundary, fixture replay
npx tauri build --no-bundle -- --locked
./src-tauri/target/release/aibus-desktop
```

`npx tauri dev` also works for poking at the UI with hot reload.

## What to check and write down

1. The window opens titled "aibus Desktop".
2. The banner says **Fixture** with "Recorded fixture, not a live run".
3. In the Run and Trace workspaces the graph grows over about 5 seconds to one `lead` agent and two
   subagents (`reader-a`, `reader-b`), each with a tool count, and a labelled delegation edge to each.
4. The Timeline panel lists the normalised events and scrolls as they arrive; clicking a row, a node or
   an edge label highlights it and fills Details, with the supporting event ids for an edge.
5. The terminal you started the app from prints the Tauri and WebKit versions.
6. Switch System Settings > Appearance between Light and Dark: the panels, banner and tabs follow.
7. Dockview: drag a tab to split, resize a sash, and check nothing renders blank or flickers.
8. Measurements, while the app is idle after the replay:

   ```sh
   ps -o pid,rss,%cpu,comm -p $(pgrep -f aibus-desktop) ; \
   ps -o pid,rss,%cpu,comm -p $(pgrep -f 'com.apple.WebKit') 
   ls -l src-tauri/target/release/aibus-desktop
   ```

   Record RSS of the app plus its WebKit WebContent and Networking processes, CPU over 30 s, binary
   size and how long the first `cargo build` took.

## Providers and runtime controls (#312)

Run this on the branch `feat/312-runtime-controls`, with `busfactory` built from the same tree on PATH and the app started from a project directory.

1. Providers lists each installed extension with its version, sign-in commands and publisher. "Check codex" (or claude) shows the CLI version.
2. Start a workflow of two `busfactory` steps. It shows up under Scheduled runs, and a held step lists what an approval says yes to.
3. Approve it, and cancel a second run while it is going. Both states match `busfactory` in the terminal.
4. A control that is off shows its reason as text, in light and dark.

## Recording the result

Add a "macOS (MacBook, YYYY-MM-DD)" section to [B1.1-go-no-go.md](B1.1-go-no-go.md) with the macOS
version, chip, WebKit version, the numbers from step 8, and any rendering or input difference from
the Linux run (fonts, scrolling, dockview drag, dark mode). If any step fails, open a bug with the
four headings and link it from that section. B1.5 (#308) reads that section before it confirms the
go/no-go.
