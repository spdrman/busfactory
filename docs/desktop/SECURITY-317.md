# Desktop security review and compliance checklist (#317)

Date: 2026-12-08. Reviewed with the live graph (#310) and the runtime controls (#312) in.

## What the webview can do

Eight commands, each granted by name. No argument is a path, a program, an argument vector or a URL.

| Command | The webview sends | What the host does |
|---|---|---|
| `bridge` | `runs` or `fixture`, and one typed request | Read only. A run id is letters, digits, `.`, `_`, `-` |
| `fixture_start` | nothing | Writes the compiled-in capture into the app's cache |
| `provider_overview`, `run_overview` | nothing | Reads the extension store, workflows, run journals and worktree names |
| `provider_probe` | an installed extension id | Runs that extension's CLI with `--version` and `--help` through the extension sandbox |
| `workflow_start` | a workflow name from the list, task text up to 32 KiB | Starts `busfactory workflow run -- <name> <task>`, at most 4 at once |
| `workflow_resume` | a run id, optionally an approval or reconciliation | Checks the answer against the holds on disk, then starts `busfactory workflow resume` |
| `run_cancel` | a run id | SIGTERM to a process this app started, nothing else |

`workflow_start` and `workflow_resume` are the powerful ones: a script running in the page could start
a listed workflow with any task, or approve a held step by repeating the holds the overview shows it.
The page loads only the app's own code (below), and that is what stands between the two. There is no
native confirmation dialog (finding D6).

| Surface | State | Held by |
|---|---|---|
| Commands | the table above | `boundary_317::capability_grants_exactly_the_listed_commands_and_nothing_from_tauri_or_a_plugin`, `commands_310`, `controls_312` |
| Plugins | None. No shell, fs, http, opener, process or updater plugin on either side | `boundary_317::no_tauri_plugin_is_linked_on_either_side` |
| Remote origins | No capability names one | the capability test above |
| CSP | `default-src 'self'`, scripts only from the app, connections only to the app and Tauri IPC, no objects, base, frames around it or form posts. `style-src` keeps `'unsafe-inline'`, which dockview and the graph's inline styles need | `boundary_317::csp_allows_only_the_apps_own_content` |
| Navigation | **Fixed here.** The window could navigate anywhere: a CSP does not cover that. It now stays on the app's own origin (plus Vite under `tauri dev`) | `boundary_317::the_window_only_navigates_to_the_app_itself` |
| Which `busfactory` runs | Next to the app, else `PATH`; absolute directories, a file others can't write. **Fixed here:** a file in a world-writable directory is refused too | `boundary_317::the_command_is_not_taken_from_a_directory_others_can_write` |
| External links | Extension manifests now bring links. `ExternalLink` accepts plain https only, without credentials, control or bidi characters. There is no host command to open one, so in the app a click may do nothing | `desktop/src/shell/ExternalLink.test.tsx`, manifest validation |
| Untrusted text | React renders it as text. No `dangerouslySetInnerHTML`, `innerHTML`, `eval` or markdown renderer in `desktop/src`. **Fixed here:** control, bidi and zero-width characters are written out in trace ids, times and gap reasons, workflow and project names, and extension summaries and link labels | `aibus-bridge/tests/clean_317.rs`; the rest read by hand |
| Paths | **Fixed here:** asking for an unknown run answered with the full trace directory. Control errors strip the app's own directories (`Dirs::scrub`) | `clean_317::an_unknown_run_is_refused_without_naming_the_directory_317` |
| Stored state | `localStorage` holds theme, workspace and dock layout only | `desktop/src/shell/prefs.ts` |
| Logs | The host prints its Tauri and webview versions. A launched run's stderr goes to a file in a private cache directory; its last line, redacted, is shown when it fails | `src-tauri/src/controls.rs` |

## Credentials and traces

- No bridge DTO has a field named for a credential, payload or path
  (`commands_310::no_bridge_dto_has_a_field_for_a_credential_a_payload_or_a_path_310`), and no reply for
  the fixture carries one. The first is a check on field names, not on values.
- The trace store redacts before it writes (`aibus-trace/src/store.rs`), and control messages go through
  the redactor again. Redaction is best effort for a secret nobody registered.
- The desktop app has no trace export.
- Vendor sign-in stays with the vendor CLI. The app shows the status and sign-in commands and runs
  neither.

## Extension trust

The app installs and enables nothing. It shows what `Store::resolve` accepts, with the publisher,
signature, content hash and quarantine notes, and blocks what a launch would refuse. A manifest's
`[ui]` table holds words and https links only and grants nothing. The rules underneath are in
[SECURITY-REVIEW-295.md](../SECURITY-REVIEW-295.md).

## Findings still open

(D1, hidden characters from the bridge, is fixed above. Step keys need no pass: the compiler only
accepts `[a-z0-9_-]` names for them.)

| # | Finding | Where it goes |
|---|---|---|
| D2 | The AppImage bundles copies of WebKitGTK, GTK and other LGPL libraries, which #317's licence rule rules out for anything I link and ship. The `.deb` only depends on the distribution's packages | the AppImage is built and tested but not published; owner decision |
| D3 | On Linux, Tauri itself links the system's WebKitGTK and GTK (LGPL), dynamically. There is no Tauri app on Linux without them | owner to accept as a platform dependency |
| D4 | The AppImage build downloads packaging tools that no lockfile pins | their hashes are recorded in `provenance.json` |
| D5 | `freezePrototype` is off: I have not checked that dockview or the graph work with it | follow-up |
| D6 | Starting and approving a run need no confirmation outside the page | follow-up |
| D7 | The last line of a failed run's stderr can name a file outside the directories that are stripped | follow-up |
| D8 | `provider_probe` has no limit on how many run at once | follow-up |

## Dependencies fixed here

`desktop/src-tauri/Cargo.lock` was stale (`cargo build --locked` failed), and `cargo deny` found
`serde_json` 1.0.154 (RUSTSEC-2026-0649, -0650), `cookie` 0.18.2 (RUSTSEC-2026-0594) and a yanked
`pin-project-lite`. All are updated, and the root `Cargo.lock` has the same `serde_json` fix with a
floor in `aibus-testkit/tests/workspace.rs`. `proc-macro-error` (unmaintained, build time, through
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
container, started under Xvfb until the page had asked the host for the fixture replay, then removed:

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
