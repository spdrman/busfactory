# Desktop security review and compliance checklist (#317)

Date: 2026-12-08. Reviewed on top of the `busfactory` rename branch (#426), before the runtime controls
of #312 exist. **The review has to be repeated over the commands #310 to #312 add**; the rows marked
"again after #312" are the ones that can change.

## What the webview can do

| Surface | State | Held by |
|---|---|---|
| Commands | `replay_fixture` and `stack_info`. Neither takes a path, a command line, a URL or a program name | `boundary_317::capability_grants_exactly_the_listed_commands_and_nothing_from_tauri_or_a_plugin` (again after #312) |
| Plugins | None. No shell, fs, http, opener, process or updater plugin on either side, so there is no generic way to run anything from the page | `boundary_317::no_tauri_plugin_is_linked_on_either_side` |
| Remote origins | No capability names one | the capability test above |
| CSP | `default-src 'self'`, scripts only from the app, connections only to the app and Tauri IPC, no objects, base, frames around it or form posts. `style-src` keeps `'unsafe-inline'`, which dockview's inline styles need | `boundary_317::csp_allows_only_the_apps_own_content` |
| Navigation | **Fixed here.** The window could navigate anywhere: a CSP does not cover that. It now stays on the app's own origin (plus Vite under `tauri dev`) | `boundary_317::the_window_only_navigates_to_the_app_itself` |
| External links | `ExternalLink` accepts plain https only, without credentials, control or bidi characters. Opening one still has no host command, so in the app a click may do nothing | `desktop/src/shell/ExternalLink.test.tsx` (#307) |
| Untrusted text | React renders it as text. No `dangerouslySetInnerHTML`, `innerHTML`, `eval` or markdown renderer in `desktop/src` or the shared packages | read by hand; again after #312 |
| Stored state | `localStorage` holds theme, workspace and dock layout only | `desktop/src/shell/prefs.ts` |
| Logs | The host prints one line, a step count | `src-tauri/src/lib.rs` (again after #312) |

## Credentials and traces

- The fixture payload carries no credential name, path, prompt or raw vendor line
  (`nothing_credential_or_raw_crosses_the_boundary`).
- No `aibus-bridge` DTO has a field for a credential, an environment, an argv or a payload
  (`boundary_317::no_bridge_dto_has_a_credential_or_payload_field`). That is a check on field names,
  not on values.
- The trace store redacts before it writes (`aibus-trace/src/store.rs`). Redaction is best effort for a
  secret nobody registered.
- The desktop app has no trace export.

## Extension trust

The desktop loads, installs and starts no extension today. The rules for the CLI side are in
[SECURITY-REVIEW-295.md](../SECURITY-REVIEW-295.md). Again after #312.

## Open findings

| # | Finding | Where it goes |
|---|---|---|
| D1 | `aibus-bridge` passes agent ids, roles and tool names from a trace through without the `view::clean` pass the TUI uses, so bidi and control characters would reach the page (as text, not markup). The webview does not call the bridge yet | close when this branch moves onto #312 |
| D2 | The AppImage bundles copies of WebKitGTK, GTK and other LGPL libraries, which #317's licence rule rules out for anything I link and ship. The `.deb` only depends on the distribution's packages | the AppImage is built and tested but not published; owner decision |
| D3 | On Linux, Tauri itself links the system's WebKitGTK and GTK (LGPL), dynamically. There is no Tauri app on Linux without them | owner to accept as a platform dependency |
| D4 | The AppImage build downloads packaging tools that no lockfile pins | their hashes are recorded in `provenance.json` |
| D5 | `freezePrototype` is off: I have not checked that dockview works with it | follow-up |

## Dependencies fixed here

`desktop/src-tauri/Cargo.lock` was stale (`cargo build --locked` failed: `signal-hook` was missing), and
`cargo deny` found `serde_json` 1.0.154 (RUSTSEC-2026-0649, -0650), `cookie` 0.18.2 (RUSTSEC-2026-0594)
and a yanked `pin-project-lite`. All are updated. `proc-macro-error` (unmaintained, build time, through
Tauri's GTK3 bindings) is ignored until 2027-03-08.

## Compliance checklist

| Item | How | State |
|---|---|---|
| Rust licences, advisories, sources | `cargo deny --locked check` in `desktop/src-tauri` (`deny.toml` there) | ok, with the exceptions below |
| npm licences, `desktop` and `shared-ui` | `node tools/desktop/licences.mjs` after `npm ci` in both | ok, with the exceptions below |
| No GPL, AGPL, proprietary or per-seat dependency | the two checks above | ok for crates and npm; see D2 and D3 for system libraries |
| Third party notices in every package | `tools/desktop/notices.mjs`, bundled by `tauri.bundle.conf.json` | ok |
| Shared UI colour values | owner sign-off recorded in `shared-ui/LICENSING.md` | ok |
| No provider CLI or credential bundled | [INSTALL.md](INSTALL.md) | ok |
| No signing, notarisation or updater | `boundary_317::packaging_turns_on_no_updater_or_signing_and_ships_the_notices` | ok |
| Provenance of artefacts | `SHA256SUMS`, `provenance.json` (source commit, the tree id `tools/release-attest` signs, toolchains, lockfile hashes) | recorded, unsigned |

Licences outside #317's list, each allowed by package name only, **for the owner to confirm**:

- MPL-2.0: `cssparser`, `cssparser-macros`, `dtoa-short`, `selectors`, `option-ext` (all through Tauri)
- Zlib: `foldhash`
- Apache-2.0 WITH LLVM-exception: `target-lexicon` (build time)
- npm, build and test tooling only, nothing shipped: `caniuse-lite` (CC-BY-4.0, through
  `@vitejs/plugin-react`), `@csstools/color-helpers` (MIT-0)

## Install tests

2026-12-08, x86_64, packages built in the Rust 1.90 bookworm image, each installed in a fresh
container, started under Xvfb until the page had received the whole replay, then removed:

| Distribution | .deb | AppImage |
|---|---|---|
| Ubuntu 22.04 | pass | not run |
| Ubuntu 24.04 | pass | pass (not published) |
| Debian 12 | pass | not run |

Xvfb with software rendering and WebKit's sandbox off, so this says nothing about a real desktop
session. macOS: nothing has been built or run.

## Releasing the preview

`release.yml` does not build the desktop app. To attach a preview to a release: build with
`tools/desktop/package.sh` from the attested commit, run `tools/desktop/install-test.sh deb` on the
three distributions, check that `source_tree` in `provenance.json` equals the tree hash in
`release-attest/attestation.json`, then upload the `.deb` (and the macOS files once someone has tried
them) with their `SHA256SUMS` and `provenance.json`. Linux and macOS builds each write their own pair,
so rename them per platform when uploading both.
