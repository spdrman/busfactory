# Verifying the desktop app on macOS

**Not run.** On 2026-12-08 I waived this check as a condition for merging the desktop work
([record](https://github.com/spdrman/busfactory/issues/303#issuecomment-7535963150)). Nothing below has been done, so don't read any of
it as a result. The steps stay for whoever does run them...

I built and ran the desktop app on Linux only (docker, under Xvfb). Nobody has built or opened it on a
Mac yet, so everything macOS-specific is unverified until these steps are done on the MacBook by the
owner. One run covers the whole desktop line (#309 to #317) and the release gate (#318), because
`feat/318-release-gate` holds all of it. Allow half an hour plus the first Rust builds.

Nothing needs the network beyond npm and crates.io. The replayed fixture needs no provider login. The
one step that starts a real run (6) uses whatever account `busfactory` already has, and you can skip it.

## Prerequisites

- Xcode command line tools (`xcode-select --install`). WKWebView ships with macOS, so there is no
  webview package to install.
- Rust through rustup. The repository pins 1.89 and `desktop/src-tauri/rust-toolchain.toml` pins 1.90,
  and rustup fetches each the first time cargo runs there.
- Node 22 (or 20+), with npm.

This is a deliberate exception to the "no host toolchain on the Mac" habit: a macOS desktop build
cannot run in a Linux container, so it has to be native. Keep it to this checkout.

## Build

From the repository root. `shared-ui` has to be built before anything in `desktop`.

```sh
git fetch origin && git switch feat/318-release-gate && git pull      # or main once the desktop PRs merge
cargo build --locked -p busfactory                                        # the busfactory the app will start
(cd shared-ui && npm ci && npm run build)
cd desktop
npm ci                                   # .npmrc sets ignore-scripts, so no install scripts run
npx tsc --noEmit && npx vitest run       # note the file and test counts
(cd src-tauri && cargo test --locked)    # command list, IPC boundary, fixture replay, controls
npx tauri build --no-bundle -- --locked
```

`recordings_313` (one of the host tests) has only run on Linux. If it alone fails here, write that down
and carry on.

Start the app from a project directory with a `.busfactory` folder, with the `busfactory` you just built
first on `PATH`:

```sh
repo=$(cd .. && pwd)
mkdir -p /tmp/bf-verify/.busfactory && cd /tmp/bf-verify
PATH="$repo/target/debug:$PATH" "$repo/desktop/src-tauri/target/release/busfactory-desktop"
```

If you ever ran the early spike build, its webview data is still under
`org.devshell.busfactory.desktop-spike` in `~/Library`. Nothing reads it now: the app is
`org.devshell.busfactory.desktop` and starts with the default theme and layout.

## What to check and write down

### Shell and graph (#310, #307)

1. The window opens titled "busfactory Desktop", and the banner says **Fixture** with "Recorded fixture, not
   a live run".
2. In Run and Trace the graph grows over about 5 seconds to one `lead` agent and two subagents
   (`reader-a`, `reader-b`), each with a tool count and a labelled delegation edge. Clicking a node or an
   edge label fills Details, with the supporting event ids for an edge.
3. The terminal prints the Tauri and WebKit versions.
4. Switch System Settings > Appearance between Light and Dark: panels, banner and tabs follow, and both
   read well. Cmd+Shift+L toggles it in the app.
5. Dockview: drag a tab to split, resize a sash, and check nothing renders blank or flickers.

### Designer and runtime controls (#309, #312)

6. Workflow: **New**, name it, add a second step, tick `shell` under "Hold for a person's yes",
   **Review changes**, **Write file**. The Gate field is read only and says how to add one.
   Providers: start that workflow (this needs an account `busfactory` already has, skip if you would
   rather not). The held step lists what an approval says yes to. Approve it, start a second run,
   approve that too and cancel it while it is going. Both states match `busfactory` in the terminal.
7. Providers lists each installed extension with its version, sign-in commands and publisher, and "Check"
   shows the CLI version. A control that is off shows its reason as text, in light and dark.

### Timeline, replay and diagnostics (#311, #314, #315)

8. Trace: the timeline lists the events, picking a row moves the graph and the details with it, and the
   waterfall folds and unfolds. For a run with a file, Reveal shows it in Finder and Open opens it.
9. Replay & Compare: step back and forward and press Play. Compare two recorded runs: a number nobody
   recorded says "missing", not zero. Diagnostics: an evidence button jumps the replay to that event.

### Keyboard and reopening (#313)

10. Cmd+K opens the palette, switches workspace and closes with Escape.
11. Quit and start again: the same run, workspace and theme come back.

### Speed (#316)

12. **Watch the live append.** Nothing is measured in WKWebView. Replay the fixture a few times and,
    if you did step 6, watch a real run grow with the timeline open: it should stay on the newest event
    and show each one without a visible lag. On Linux the late appends are fixed ([PERF-316.md](PERF-316.md)),
    except that a run that has been quiet for 2 s is looked at once a second, so the first event after
    a pause can take about that long.

### Measurements

13. While the app is idle after the replay:

    ```sh
    ps -o pid,rss,%cpu,comm -p $(pgrep -f busfactory-desktop) ; \
    ps -o pid,rss,%cpu,comm -p $(pgrep -f 'com.apple.WebKit')
    ls -l "$repo/desktop/src-tauri/target/release/busfactory-desktop"
    ```

    Record RSS of the app plus its WebKit WebContent and Networking processes, CPU over 30 s, binary
    size and how long the first `cargo build` took.

### Package (optional, #317)

14. From the repository root, `sh tools/desktop/package.sh app,dmg out`, then open the result as
    [INSTALL.md](INSTALL.md) describes. The app is `busfactory Desktop.app` and the file names end in
    `_unsigned-preview`. A macOS file only goes into a release if this step produced one
    and it opened.

## The licence yes (#317)

The three lines under "For the owner" in [SECURITY-317.md](SECURITY-317.md) are accepted as
recommended (2026-12-08), so there's nothing to answer here.

## Recording the result

Add a "macOS (MacBook, YYYY-MM-DD)" section to [B1.1-go-no-go.md](B1.1-go-no-go.md) with the commit you
checked (`git rev-parse HEAD`), the macOS version, chip, WebKit version, the numbers from step 13, what
you saw in step 12, and any rendering or input difference from Linux (fonts, scrolling, dockview drag,
dark mode). If a step fails, say so there; the fix goes into its own pull request, red test
first. B1.5 (#308) reads that section before it confirms the go/no-go.
