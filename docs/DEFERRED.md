# Deferred work

Things I cut from an issue's scope on purpose, with where they stand. One section per issue.

## #373 send guidance to a Claude Code session (phase 2 of #348)

* Fork into busfactory (start a new session from a tapped one) is not built. It is a follow-up.
* The live check of the `[busfactory]` message line is not done. The line format for a sender that is not a Claude session is not documented, so the tests pin what busfactory controls (consent, limits, audit, refusals), not what the session does with the line. Someone with a real session needs to send one line and see how the session's own screen shows it.
* Delivery is always reported as `delivery unknown`. Marking a send delivered needs a later event that proves it, and phase 1's hook events do not name the message.
* The rate limit counts the audit rows inside the session's lock, but the count is global and the lock is per session, so two different sessions sent to at the same instant can each see 9 rows and both send. Each send still needs a person at a terminal, so I left it. A global flock around count and append would close it.
* The socket is checked before the confirmation and connected to after it. Re-checking right before `connect`, a parent directory owner and mode check, and a peer credential check after connect would close the window. Not done.
* Managed settings that cannot be read (unreadable, over 1 MiB, a symlink, invalid JSON) fall back to the user's settings, so the session's own setting decides. Failing closed for a managed file that exists but cannot be read is a follow-up.
# Deferred

Work that was in scope for an issue once and got cut to fit. Nothing here has an issue of its own yet.

## Attach phase 2 leftovers (#346)

I did `runtime = "attached"` in #353, and `stop_ack`, tool-call correlation and a cooperative interrupt in #346. These three are left...

* **Channels as a push transport.** `--dangerously-load-development-channels` would let busfactory push a stop or an interrupt into a Claude Code session instead of waiting for it to pull. Not built, and not checked against a live client. Until it is, an interrupt reaches the driver only on its next `stop_ack`, `stop_tool_call` or `next_stop`.
* **Codex push.** Whether a second client can attach to the thread the terminal shows, to start, steer and interrupt through the app-server, is unanswered. It needs a live Codex install and a session of the owner's, so it is an owner stop.
* **A non-letter chord to accept an attach.** The typed `/attach accept <code>` stays. A chord only matters if the owner wants it instead of the code, and nobody asked for it yet.

Also unverified here: the live behaviour of `stop_ack` and `stop_tool_call` against Claude Code. The tests use fixtures; a PostToolUse hook that calls `stop_tool_call` is not shipped.

Smaller leftovers from the #385 review, none of them a bug...

* The 10,000 reported-call cap has no test of its own (the 100-name cap does).
* Bidi and zero-width characters in a reported name rely on the shared `clean()`, which is tested elsewhere, not on a test of `tool_call`.
* A route cancel of a stop the session already pulled queues the same interrupt as the keyboard, through the same function, but only the keyboard path has a test that pulls first.

# Deferred scope

Work cut from an issue's reduced definition of done, kept here so it is not lost. Each section names
the issue it came from and what picks it up.

## B1.5 Phase 1 gate (#308)

The gate record is `docs/desktop/B1.5-phase1-gate.md`: GO-WITH-CONDITIONS on ADR-B-001. What it leaves open, and who takes it...

- **macOS run and numeric responsiveness targets.** They blocked opening Phase 2 (conditions 1 and 3 there). The targets are in the gate record now. The macOS run (`docs/desktop/VERIFY-MACOS.md`) was waived on 2026-12-08 and not run, so it stays open.
- **Bridge wiring, deltas, the per-call re-read of the trace, and a bounded graph** go to #310. The re-read costs about 53 ms per 500-event batch at 10,000 events and about 0.6 s at 100,000.
- **Virtualised timeline** goes to #311, **command grants and the DTO credential test** to #312, **Playwright on the real webview and keyboard access to graph nodes** to #313.
- **Webview timings at medium and large** (first render, latency, memory, graph interaction) and **React Flow with memoisation** are unmeasured; nothing here runs a webview at scale.

## B1.1 Tauri desktop spike (#304)

I cut these from the spike on 2026-11-22. B1.5 (#308) reviews them with the go/no-go.

- **Live Claude Code data in the desktop app.** The spike replays the A1.1 capture through the real
  normaliser, labelled as a fixture. Following a live supervised run means tailing a `TraceStore`
  from the host and streaming new snapshots over the same channel. That needs a launch command with a
  bounded argument set (no command strings from the webview), so it belongs with the run workspace
  slice of Phase 2, not a spike.
- **macOS build and run.** Unverified; owner steps are in `docs/desktop/VERIFY-MACOS.md`.
- **Timing benchmarks.** The Linux numbers in `docs/desktop/B1.1-go-no-go.md` are observations from
  two Xvfb runs on the NAS, not benchmarks. A queued Mercury run (`bench-queue.sh`) can repeat them once
  Phase 2 has a workload worth timing.
- **Shared UI components.** Done in #307: the shell uses the shared primitives and tokens.
- **Bundling and signing.** `bundle.active` is false. AppImage/deb, `.app`/`.dmg`, notarisation and
  updater keys are release work, not spike work.

# Deferred work

Scope that was cut from an issue on its way to closing, with the reason and what picks it up. One
section per issue.

## #288 A2.3 Jev policy engine, deterministic DAG scheduler and approval gates

I landed the scheduler as a pure state machine (`route::sched`), the approval gates on it and the
dry run. These parts are not in it:

- **No run path uses the scheduler yet.** `busfactory route run`, the `route` tool and the TUI still
  walk the chain runner (`route::execute`). Wiring one host onto `RouteScheduler::advance` / `report` is the
  next stop, and the "the scheduler (#288) runs it" refusals stay until a host exists.
- **The chain runner's OpenRouter-account stops.** A `busfactory` stop whose account (or per-account
  fallback) is OpenRouter's runs on the chain runner without asking Jev, because the chain runner
  delegates with `account: None` and the account is picked in the launcher, which does not know the
  run is a route stop. Threading that through `Command::Delegate` touches about 24 call sites, so it
  goes with the host wiring above. The scheduler path does check it (`set_account` re-runs Jev and
  returns `Stop`).
- **A person answering in the TUI and CLI.** `RouteScheduler::approve` and `deny` need a name and log it,
  but nothing prompts for them yet; the live driver handoff fixture's consent is still an environment
  variable. This comes with the host wiring too.
- **Linux unattended runs** wait for the subreaper helper (#352, PR #370). The scheduler starts
  nothing itself, so it has no code that depends on it.
- **The #104 MCP caps** (`--max-executions`, `--max-concurrent-executions`, `--max-cost-usd`) are not inputs to
  `max_driver_shifts` / `max_parallel` yet.
- **Cost and latency preference** (spec 5.2 rule 6): nothing has evidence-backed numbers, so there is
  no ranking rather than a made-up one.

## #289 A2.4 Durable busfactory state, checkpoints, attempts and crash reconciliation

I landed durable journaled transitions, `requires_reconciliation`, a new attempt id per retry with the old trace kept read-only, and the persisted driver handoff spent set (`route::durable`, D-289). These parts are not in it:

- **No host uses `Run` yet.** Like the scheduler (#288), nothing in `busfactory route run`, the TUI or the MCP tool drives it, and nothing chooses where `<root>` lives. That comes with the host wiring.
- **Queue position and checkpoint references.** There is no queue across runs to have a position in yet, and no stop writes a checkpoint the journal could point to.
- **Recorded-trace replay across attempts, `rerun --isolated`, and the manifest and environment-difference reports.** `trace` reads any attempt's records, but there is no command, no rendering and no environment manifest to diff. The command spelling question (`busfactory rerun` or `busfactory runs rerun`) stays open with it.
- **Vendor-session resume capability gates.** A vendor stop is never resumed: it starts over in a new session after a yes. A documented resume API per vendor, and how `/resume` (#124) maps onto `vendor_resume`, are not done.
- **Detecting live or orphaned CLI processes.** The run lock tells a live busfactory from a dead one; a child process that outlived its busfactory is not looked for.
- **Causl.** Spec 7.4 asks for its event persistence and snapshot durability to be validated before crash recovery depends on it; nobody has, so the journal is plain JSONL.
- **Crash-safety edges the review found.** The new run directory's entry in `<root>` is not synced after it is created, so a power cut right after `create` could lose the whole run. `retry` returns an error if making the old journal read-only fails, although by then the run already is the new attempt. `open` does not check a retry's `previous` id or carried spent set against the earlier attempt's journal. And the failed-write cut-back (the `broken` latch) and the skip of an empty attempt in `open` have no tests, since both need fault injection.
- **Upgrades.** A new Jev policy revision makes `RouteScheduler::new` refuse the pinned plan, so a run that was in flight across an upgrade cannot be reopened. It fails closed; carrying such a run over (or finishing it on the old revision) is not designed.
- **Tamper resistance against someone who can write the run directory.** The hash chain catches an edit that changes a decision on replay, but someone with write access can rewrite the whole journal consistently. An HMAC keyed from the keychain would close that, same as the D-360 note.

## #290 A2.5 Git worktree attempts, parcels, code review and fleet UX

I cut this to the library layer in `busfactory_core::worktree`: a worktree per write attempt with its base commit pinned under `refs/busfactory/base/<id>`, one repository lock around every change to the repository, cleanup that keeps uncommitted work, and `review` / `approve` / `reject` with no automatic merge. These parts are not in it:

- **No host calls approve or reject yet.** There is no `busfactory attempts` command, TUI screen or MCP tool, so an operator cannot reach `review`, `approve` or `reject` from the product. That needs a decision on where the prompt lives, and it comes with the scheduler host wiring in #288's deferred list.
- **The fleet view is `/runs` as it is (#284).** It does not list worktree attempts, and the issue's "pause" is not built: no documented CLI control capability pauses a run, so there is nothing honest to call. Stop and inspect are the ones `/runs` and `busfactory runs` already have; routing the fleet's stop through #274's `session_cancel` stays open.
- **Test reports and parcel hashes beyond the patch.** `review` hashes the patch (SHA-256). Running the project's tests in the attempt, storing their report, hashing other parcels, and writing the task-run association and git status before and after into the run manifest (spec 4.3) are not done.
- **Resuming a path is not exclusive.** `create` on a worktree that is already there hands it back, so two runs given the same run id share one tree. Distinct run ids never do. A claim on the attempt (a lock file that dies with its process) would close this.
- **A second `approve` after a conflict.** The conflict is aborted and the attempt kept on `busfactory/<id>`, but calling `approve` again fails on the existing branch. Resolving the conflict, by rebasing the attempt or merging by hand, is the operator's job for now.
- **Ignored files** in a rejected or approved attempt are not captured in its patch, and `reject` removes them with the checkout.
- **Windows** is untested: paths and the lock use `fs4`, but I only ran the tests on Linux.
- **Two small things in `create`** (from review): the parent directory is made before the "inside the repository" check, so a refused path can leave an empty directory behind, and `git worktree prune` there clears every stale registration of the repository, not only this attempt's.
- **A swapped `.git` file in the attempt's checkout.** The attempt's tree is the driver's, so it can replace the `.git` file (the `gitdir:` pointer) with one pointing elsewhere before `review` or `approve` run git inside it. Checking that the pointer still names this repository's `worktrees/<id>` directory before every call is the follow-up.

## #368 Protected-path rule misses /private/var on macOS

I fixed the protected-path rule and the path-tool specifiers so they compare resolved paths. Two
gaps came up in review that were already there before this change, and I left them alone:

- **Case-insensitive filesystems.** The protected-home check (`starts_with`) and the glob match are
  case-sensitive, so on APFS (or any case-insensitive volume) a write to `~/.CONFIG/BUSFACTORY/x` that
  creates new directories, or to `/tmp/OUT/x` against a deny on `/tmp/out/**`, isn't caught by the
  rule. Fixing it means folding case per volume (or comparing against what the filesystem reports
  for the existing part of the path), which is its own change.
- **A rule that names a symlinked file.** A rule with no glob that names a symlink to a file, say
  `write(/tmp/link)`, only resolves its directory, never its last component, so it can't meet the
  canonical subject (the link's target). Resolving the last component too would let the link's
  owner move where the rule points, so it needs the same owner check the allow side has.

Scope I cut on purpose, with where it goes. I add a section per piece of work and I do not open issues for these.

## B1.4 desktop shell and workspace layout (#307)

I built the shell, the four workspaces from a list, the shared primitives and tokens, theme, shortcuts, state notices, safe external links and the saved dock layout, all in `desktop/src`. Left for later...

- **The bridge wiring.** The Tauri commands and the `Channel` that carry a `Request` to `busfactory_bridge::handle_json` are not added: `desktop/src-tauri` still only has the two spike commands. The Run and Trace workspaces keep reading the fixture replay. It needs a build of `src-tauri` with WebKitGTK, which the main gate does not have.
- **Live tailing and the open-run summary row** (both listed under B1.3) wait on that wiring.
- **An opener command for external links.** `ExternalLink` only accepts plain https URLs and hands them to an injected opener. The default is `window.open` with `noopener,noreferrer`, which a Tauri webview may block. A host command (no shell or opener plugin in the capability) is the proper fix and needs the Rust build too.
- **Native window size and position across restart.** The dock layout, workspace and theme persist in webview storage. The window frame itself needs `tauri-plugin-window-state` (or a small host command), again Rust. `tauri.conf.json` now sets a 640 by 480 minimum so small windows stay usable.
- **Playwright and GIFs.** The suite is vitest in jsdom. Nothing drives the real webview, so layout at small sizes and mixed DPI is untested. Spacing tokens, some font sizes, a 720px media query and the graph SVG size are fixed pixels, so I am not claiming the layout scales.
- **Webview parity on macOS and Linux.** Not run on either (no Tauri build ran). Steps stay in `docs/desktop/VERIFY-MACOS.md`.
- **Keyboard use of graph nodes.** The graph is an `svg` with `role="img"` and click-only nodes, so tool nodes cannot be selected from the keyboard. Making them operable means restructuring the graph for assistive tech, which I left for a follow-up.
- **Replay and Compare** is #314: one more entry in the list in `App.tsx`.

## B1.3 typed bridge (#306)

I landed the Rust half in `crates/busfactory-bridge`: versioned DTOs over the `busfactory-trace` projections, the run cursor, gap detection and resubscribe, a bounded channel feed, and the generated TypeScript bindings with a contract test. What I left for the desktop shell (#307):

- The Tauri commands and the `Channel` that carry a `Request` to `busfactory_bridge::handle_json` and a batch to the UI. `ts/bridge.ts` takes an injected `invoke`, so wiring it is one function there.
- Live tailing. `stream` and `handle` re-read the trace file per call, which is right for a recorded run and for catch-up, but a run still being written wants a watcher that pushes new batches. The cursor protocol does not change.
- A second `RunRow` style summary for a run that is still open (the fleet row is built from the whole file today).
- Running the generated TS through `tsc` and a React consumer in CI: the contract test checks the bindings against the Rust and that `bridge.ts` imports only generated types, and I type-checked `bridge.ts` by hand, but there is no TS toolchain in the workspace yet.
- The "TUI and desktop share state" check from the issue: the bridge reads the same `busfactory_trace::project` and `view::fleet` the TUI uses, so there is no second projection, but nothing yet drives both from one running session (that needs the control socket of #274 and the shell).

## #305 B1.2 Shared React components (PR #374)

What #305 closes with: six primitives (`Button`, `TextBox`, `Checkbox`, `FormRow`, `Dialog`, `Tabs`) and
the design tokens in `shared-ui/`, the npm licence gate, and the `consumers/busfactory-smoke` consumer that
imports them by package name. What I left for later...

- **Desktop app consumption moves to #307 (B1.4).** `desktop/` has no React frontend yet, so the busfactory
  consumer today is the smoke app. B1.4 builds the shell from these primitives and tokens: it adds
  `@sharedui/design-tokens` and `@sharedui/react-primitives` to the desktop `package.json`, imports them
  by name (no copied source), and the smoke app stops being the only consumer.
- **Licence of the token values.** Settled: the owner confirmed MIT on 2026-11-24 (see `shared-ui/LICENSING.md`).
- **Separate semver repo.** The packages live in `shared-ui/` here; `git subtree split --prefix=shared-ui`
  makes the repo once the owner picks its org and name. Publishing the `@sharedui` scope waits on that too.
- **More components.** Card, Badge, Chip, RadioGroup and the rest that `shared-ui/INVENTORY.md` classes as
  reusable. Icons wait on a licence-clean icon set.
- **Data grid package.** TanStack Table plus Virtual, when B1.4 or later has a real use for it.
- **Webapp adoption.** Moving the webapp onto the packages is a webapp change and needs paulotten's review.
  The local `scripts/webapp-consumer-check.mjs` run is the cross-consumer check until then.

## A3.1 extensions (#291), cut on 2026-11-22

- Install, login-state and launch tests against a real Kimi Code, Copilot CLI, Cursor Agent and
  Qwen Code, then replacing the synthetic fixtures with recordings and tightening `cli_versions`.
- Tool failure and error-result mappings, which need each CLI's real failure events.
- A published community fixture pack. The fixtures sit under `examples/extensions/<name>/fixtures`
  for now, and where to publish them (repo, the A2.1 catalog or a release asset) is still open.
- Building anything for xAI/Grok or DeepSeek: both have a first-party CLI (Grok Build, and DeepSeek Harness `dsh` with `--profile headless/acp/sdk`, read 2026-11-25) and both stay `disabled` until their terms and login flows are read. See `docs/PROVIDER-FEASIBILITY.md`.
- Host policy for the new extensions: `sandbox::OFFICIAL_CLIS` only lists claude, codex, gemini and kimi, so `copilot`, `cursor-agent` and `qwen` are refused with `NotOfficial` until the user adds them to `extra_official_clis`, and `flags.rs` has no per-CLI flag list for them, so once added only the denylist checks their argv. Adding them to the allowlist with flag lists is a core edit that waits until a real CLI of each has been read.

## A3.3 evaluation datasets, experiments and suggestions (#293)

I built the library part in `busfactory-trace` (`eval`, `experiment`, `suggest`): the case and suite schema, `evaluate` into a versioned `EvaluationResult` with assessor provenance, `plan` and `compare` for A/B experiments over recorded traces, `Comparison::judge`, and four kinds of suggestion. This is what I cut...

- **`busfactory eval run <suite> --variants A,B` and `busfactory runs compare`.** There is no CLI yet. The functions take recorded runs and the outcomes of the deterministic commands, so nothing drives a provider or runs a test command from them. A runner that launches the variants, runs each case's commands in its fixture checkout and records the outcomes is the next piece.
- **Real timed A/B runs.** The ten cases in `fixtures/eval-293/suite.json` are a schema fixture and the traces in the tests are synthetic, so no number in this PR describes a real provider. Timed runs belong on Mercury through `bench-queue.sh`, once the runner exists.
- **Reusing the A1.5 corpus (#285).** The ten cases are new; mapping the reference corpus onto the schema is not done.
- **Suggestions that need events nothing emits yet.** Routing inefficiency, unnecessary model-based routing, overqualified model assignment, unsuitable capability selection and excess approval waiting. `ConnectionDecided` has no producer, the trace carries a model name only on the lead, and approval requests and resolutions have no shared key to pair on. Not guessed at.
- **Searches are counted, not compared.** The trace holds no tool input, so "repeated search" is three or more search-tool calls by one driver, labelled a heuristic.
- **Human review intake.** The `Human` assessor and its scores are in the schema and the result; there is no screen or command to enter a score.
- **Per-driver evals (#392, H1.5).** Not built here. A case already takes an optional `agent`, which is read, written and evaluated like any case, so a per-driver suite should not need a new schema version. Whether per-driver cases need more than that field is #392's call.
- **Langfuse score export.** Linking scores and comparisons to the OTLP revisions of #292 is not done.
- **Side effects are checked by tool name only.** `evaluate` adds an `allowed_side_effects` check: a Bash, Edit, Write, WebFetch, WebSearch or other call that is not read-only and not named in the case's list fails the case, and a call the supervisor denied is ignored unless the same id also completed. The trace holds no tool input, so a path in the list is not checked, and a call with no tool name makes the check NotRun. A runner that confines the fixture checkout still has to enforce paths.
- **Privacy is recorded, not enforced.** The result carries the case's `privacy` policy, and it holds only names, counts, ids and metrics. Nothing stores or shows a payload from an eval yet, so nothing gates on it; whatever does later has to read it first.
- **Active runtime and account context.** The wall time is first to last event of the trace, there is no active-runtime metric (time spent waiting on approvals or a provider is not separated). `RunContext` has no account entitlement or limits, so a run throttled by its plan looks the same as a slow one.
- **Fixture repositories.** The ten repository paths under `fixtures/eval-293/repos/` do not exist in the tree (the suite is a schema fixture). A runner has to confine `fixture.repository` to the checkout root and refuse a `commit` that starts with a dash.
- **Denied approvals.** `permission_denials` counts `tool_failed` with reason `permission_denied`; a denied `approval_resolved` is not counted yet.
- **Rendering suggestions.** A suggestion's text carries driver ids and tool names straight from the trace, so a TUI or markdown renderer has to escape control characters and markup.
- **Run-to-run variability.** `repetitions` is in the plan and the median and p95 appear only with 3 and 20 samples. There is no confidence interval, and no pass-rate interval.

## A3.2 OpenTelemetry export (#292)

Cut from the reduced scope, still wanted:

- A retention policy (per-project retention and deletion of local traces). Export redaction is in; retention is not.
- Reading `Destination` and `Revisions` from the busfactory config file and a CLI switch. Today they are plain structs a caller fills in.
- Langfuse interop. The OTLP body follows the generic OTLP/HTTP shape, but I have not run it against Langfuse, so that row is unverified. Langfuse-specific attribute mapping (`langfuse.*`) is not done.
- Wiring the completeness diagnostics into the trace inspector.
- Scheduler decisions and provider sessions as their own spans (route decisions are events on the attempt span for now).
- The route spans of `to_otlp` are still not sent by anything. The live journeys of #800 are (docs/OTEL.md), through `busfactory_otel::Exporter`, a bounded queue with drop-on-full that the route spans can use too.
- The destination comes from the standard environment variables only. A key in the user's own config file, never a project's, is not built.
- Model and version labels on the resource (spec 7.2). Only the provider extension is exported today.

## H1.5 per-driver track record (#392)

- **Evals result type.** PR #398 (branch `feat/293-evals`, #293 / A3.3) is open now and has `EvaluationResult` in `crates/busfactory-trace/src/eval.rs`, but I wrote the `driver eval` scorecard before it and did not merge the two: the scorecard is its own minimal JSON (`scorecard_version` as a string, `agent`, `summary`, `cases[]` with `result`, `reason` and the two exit codes) and `EvaluationResult` is one row per case with `result_version` as a `u32`, a verdict (pass, fail, incomplete), checks and a run context. They should converge later: each case row becomes an `EvaluationResult` with `done_when` as a deterministic check, and the scorecard keeps only the summary, with the version types lined up. It is a different crate and a separate command, so it is a follow-up once #398 lands.
- **Cases only judge by exit codes.** A case passes when the run exits 0 and its `done_when` exits 0. Output matching, scoring and cost or turn budgets per case are not there. Cases run in the project directory, not a scratch copy, so a case whose driver writes files leaves them there.
- **Learning extraction uses the lead's model** for drivers too, one call per finished driver shift (at most four a session). A per-driver extraction model is not wired.
- **Roster suffix is read once at session start.** A driver reload (`reload_on_change`, TUI) rebuilds the roster without it until the next session.
- **`driver stats` reads the session index**, so runs of a session that was killed before it ended are not counted until `busfactory session list --rebuild` or the next start rebuilds the index.

## A3.4 Visual route comparison, causal inspector and reproducibility UX (#294)

I built the library and CLI/TUI side that exists without the desktop UI: `busfactory_trace::compare` (two runs side by side), `busfactory_trace::causal` (the typed inspector and the reproducibility report), `busfactory runs compare`, `busfactory runs repro`, `runs inspect --node --json` and `/runs compare` and `/runs repro`. These parts of the issue are not in it:

- **The graphical client.** Click-through causal evidence, trace-gap overlays, a planned-versus-actual graph overlay and the comparison view are desktop work (EPIC B Phase 2), which waits on the #303 conditions. The typed `InspectorView` and `Comparison` are the view models it would read; both serialise to JSON.
- **Planned versus actual graph comparison.** The comparison does not diff a run's `plan.json` against its execution graph, and says nothing about the critical path or retry paths. `inspect` already prints the plan next to what ran; a structured diff is not built.
- **Jev reason codes.** The comparison shows the fields of `connection_decided` events as recorded (strings and numbers, cleaned). The trace has no documented reason-code field, so nothing is explained or ranked, and a run with no `connection_decided` event shows a gap.
- **Shareable redacted run bundles.** There is no bundle format (manifest, events, artifacts, diffs) and no exporter. What a bundle contains is an open question on the issue. Whether to reuse the `.busfactory` container of #271 is undecided.
- **Git and worktree diff.** No trace records a revision or a diff, so the comparison shows the revision only when an evaluation result is handed in and always shows the diff as a gap. Recording a revision at attempt start and a diff parcel at the end needs the scheduler (#288, #289).
- **Artifact and diff contents.** Linked artifacts are listed by position, name and payload reference. Their contents are not compared.
- **`rerun`.** Still refused (#288, #289). `runs repro` says what a rerun would need and what the trace lacks. It does not check anything on this machine against it.
- **Evaluation results in the TUI.** `/runs compare` cannot take result files, so it shows quality as a gap. Only the CLI takes `--result-a` and `--result-b`.
- **The inspector's approval gate.** A prompt is shown when the delegating payload was retained, which only happens under an explicit payload policy. There is no separate per-prompt approval state to check.
- **Cross-attempt comparison inside one run directory.** A side is the whole run (all its attempts, usage summed only when every attempt agrees on the unit). Comparing two attempts of one run is not built.

## A3.5 security, compatibility, benchmark regression and the v1 gate (#295)

I wrote the review, the compatibility matrix and the gate checklist (docs/SECURITY-REVIEW-295.md, docs/COMPATIBILITY.md, docs/V1-GATE.md), fixed the four advisories the supply-chain run found, and stopped there. These are what I cut...

* **The gate is not passed.** docs/V1-GATE.md says which Phase 3 exit items are met, partly met or not met. I did not tick anything in #280 and did not tag a release.
* **Unmaintained dependencies.** `chrono` (ignored in `deny.toml` with a review-by date of 2027-02-25, because `cargo deny` would otherwise fail on it) and `zbus_names`, `zvariant`, `zvariant_derive` (cargo-audit notices only). Nobody enforces the date. Moving `rmcp` off `chrono`, or replacing `keyring`'s Secret Service path, is what removes them.
* **The causl crate's lock** (`crates/busfactory-graph-causl`, private source) was not scanned: the gate image cannot reach the git host. `cargo deny --config crates/busfactory-graph-causl/deny.toml ...` needs a run where it can.
* **`cargo-deny` and `cargo-audit` are not in the `busfactory-gate:1.89` image.** I downloaded the release binaries inside the container for the run (docs/SECURITY-REVIEW-295.md). Baking them into the image would make the supply-chain check part of every gate.
* **OTLP destination checks (F2).** A plain `http://` endpoint to a public host with credential headers is accepted. It needs the same warning a provider `base_url` already gets, in the place the destination is read from config, which does not exist yet (see the A3.2 list above).
* **Flag lists for `copilot`, `cursor-agent` and `qwen` (F3).** Same as the A3.1 list above: a real CLI of each has to be read first.
* **Benchmarks for Phase 2 and 3 code.** The committed baselines cover only the four Phase 0 benches (`commit_stream`, `hydrate_snapshot`, `render_dashboard`, causl `recompute`). The trace store write and replay, `to_otlp`, `compare` and the WASM host have no bench and no baseline. Writing them, and recording a Mercury baseline for each, is the follow-up; each one goes through `/Users/rom/workspace/bench-queue.sh` (docs/V1-GATE.md has what ran for this PR).
* **A CHANGELOG entry** for everything after 0.2.1. The release workflow reads the entry for the version it cuts, so the version number has to be chosen first, and that is the owner's.
* **A re-read of the vendor terms** before any release, as the terms gate asks (docs/spikes/A1.1-claude-code/terms-gate.md), and a dated terms record for Codex, Gemini and OpenRouter. I did not fetch any of them for this PR.
* **The end-to-end demo** of Claude Code, one more official CLI and OpenRouter through busfactory. It needs the scheduler host (#288 and #289 wiring) first.
* **A reproducibility manifest file.** `busfactory runs repro` prints what a rerun would need; there is no manifest format to publish.
* **Extension authoring tried by a third party.** The docs and the template exist; nobody who did not write them has followed them.
* **Windows, Linux aarch64 and macOS x86_64** smoke runs (docs/RELEASE.md).

## #427 Scheduler, journal and extension host on `route run`

I wired `route run` onto the scheduler. These parts are not in it...

* **One stop at a time.** `max_parallel` is accepted and not used.
* **A declared retry that asks first** (`on_fail = "retry:N:ask"`), for a chain whose author wants a yes before a stop with side effects runs again. Today the opt-in is `[approvals]`, which is asked on every re-run.
* **`openrouter` runtime and isolation on vendor stops** have no host, so such a file starts nothing.
* **Approval inside a session or the TUI.** Only the command line answers one. `RouteScheduler::deny` has no command either.
* **MCP `route_run`** still refuses what the chain runner could not run.
* **`max_wall_seconds` counts one process.** A resumed run starts the clock again.
* **A cancelled or failed run is not retried from the command line** (`durable::Run::retry` has no caller).
* **An account fallback during a busfactory stop** can move it to another provider after consent was decided.
* **Vendor CLIs were only run as stand-ins.** The live Claude Code, Codex and OpenRouter demo of docs/V1-GATE.md has still not been run.

## #311 trace timeline and inspector

* **Retries.** No event of trace schema 2 records a retry, so the inspector says "not reported (unknown)". It needs the scheduler to put one in the trace (#427 is the host that could).
* **Artifacts.** Nothing produces `artifact_created` yet (the worktree work of #290 is meant to), so reveal and open are only tested against synthetic events. Whoever produces them has to say whether `data.name` is a file in the run directory.
* **Search** covers the ids, kind, origin and note of an event. It does not search inside kept payloads; the transcript has its own find for the page on screen.
* **The #310 note** about the Trace workspace showing the newest 500 events is replaced by this work. I changed the row selectors in `tools/desktop/measure-310.mjs` to match and have not run it.
* **Linux reveal** opens the directory the file is in, it does not select the file.
* **Real webview.** First render, selection and live-append times against the condition 3 targets are not measured for the timeline, and nothing ran in WKWebView.
* **The first filter or waterfall request on a very long run** walks every event once in Rust. I did not time it at 100k events.

## #310 live execution graph

I wired the bridge into the desktop host and built the live graph. Left for later...

- **A live supervised run.** The graph follows any trace on disk by cursor, but nothing in the desktop app starts a run, so the start-up view is the labelled fixture replay.
- **macOS.** No WKWebView build, run or measurement. The steps are in `docs/desktop/VERIFY-MACOS.md`.
- **The revisit trigger on real hardware.** The numbers I have are from Xvfb with software rendering, which can't pass or fail the gate.
- **The virtualised timeline** is #311. The Trace workspace shows the newest 500 events.
- **Listing runs** (`list_runs`) still reads every recorded run in full on each call.
- **Drivers past 200 on one canvas** are counted and reachable by search, focus or expand, not drawn.

## #312 runtime controls and provider UI

I built the Providers workspace and the start, resume, approve and cancel commands. Left for later...

- **Cancel only reaches runs this app started.** There is no command that cancels another process's run, so the button says so.
- **No deny and no retry.** The command line has neither, so a held stop stays held and a failed run is started again.
- **No worktree review.** Kept worktrees are listed. Nothing in the product calls `worktree::approve` or `reject` yet, so the app doesn't either.
- **No sign-in state.** The manifest records who owns sign-in and the command that checks it. The app shows those and doesn't run them.
- **Policies are read only.** The routing policy is code, and `extension-policy.toml` is edited by hand.
- **The project is the directory the app was started in.** There is no project picker, and a run doesn't record its directory, so resuming from another project is refused by the plan hash.
- **No installing or enabling extensions from the app.**
- **A run outlives the app.** Closing the window doesn't stop it, and the next start can't cancel it.
- **Real vendor CLIs and a live run from the window** were not tried. The tests use a stand-in `busfactory`.

## B2.1 route designer (#309)

- Subagent definitions (driver files) are picked in the designer, not written by it.
- Provider capability checks are the compiler's (a stop's `requires` against its driver's tools, and each runtime's status). The negotiated per extension vector comes with the runtime controls (#312).
- Picking a project directory from inside the app: for now it is where the app was started.
- Import never replaces a file and never trusts gates; `busfactory route install --force --allow gates` does that.
- A stop's `model` reaches `busfactory` stops on the scheduler host (#288). A vendor CLI stop still takes its driver's model, and only Claude Code's aliases are passed on.

## B2.5 desktop usability and integration tests (#313)

- **A real, signed-in provider run.** The Phase 2 exit gate runs through the installed Codex extension with a stand-in CLI that plays a recorded stream. No live vendor CLI was started.
- **Approving right as a hold appears** can be refused with "this app is already working on that run" while the process that stopped on the hold is still winding down. The button should stay off until it has gone.
- **The lead model in the exit gate** is the scripted one: a stand-in `busfactory` on `PATH` adds `--script` to the real one.
- **macOS shell checks** are manual per release candidate, listed in `docs/desktop/TESTING.md`. Not done for 0.3.0: waived on 2026-12-08, not run.
- **"Replay the fixture" during the start-up listing.** With a saved run, asking for the fixture from the palette before the first listing returns gets overridden when the listing reopens that run. Nothing is lost, and asking once more gets the fixture.
- **Restored dock layouts** saved by an older build while the workspace was hidden keep their bad sizes until the panes are dragged.

## #317 desktop security and packaging

The open findings are D2 to D11 in `docs/desktop/SECURITY-317.md`. Besides those...

- **macOS package.** `tools/desktop/package.sh app,dmg out` and the Gatekeeper steps have not been run on a Mac.
- **Linux aarch64 packages.** Only x86_64 is built and install-tested.
- **Desktop in the release workflow.** Packages are built and attached by hand.
- **A real icon.** The only one is the 64 pixel placeholder.
- **Native confirmation outside the page** (rest of D6): starting and approving runs, a save that drops
  `[approvals]` or adds capabilities, importing drivers, and `artifact_open` with a page-sent `confirmed`.
  The designer already writes no gate, so what is left gives a script no command of its own.
- **`freezePrototype`** (D5) stays off until dockview and the graph are checked with it.
- **Paths in a failed run's last stderr line** (D7) outside the stripped directories can still show.
- **No limit on `provider_probe`** (D8) running at once.
- **`open`/`xdg-open` from `PATH`** (D9) without the directory check, and a file can change between the
  check and the open.
- **A linked `.busfactory/routes` or `exports` directory** (D10) is followed on save. Not tested.

## #314 recorded replay and comparison

* **Writing `journey-manifest.json` beside a trace.** Replay and Compare read it from the run directory, but nothing writes it there yet, so their provenance rows say "missing". The route host (#427) is where a run starts and should write it.
* **Rerunning from the app.** There is no rerun command; `--rerun-of` only records one in the manifest.
* **Evaluation results** are not picked up by the desktop comparison, so its evaluation row is "missing" for every run.
* **Inspector, timeline and waterfall at a cursor.** Replay shows the graph and the last 100 events at the cursor; the other views follow the live run only.
* **Graphs past 500 drivers** show the first 500 at a cursor.
* **Large runs.** Seek time and snapshot memory at 100k events are not measured, and a comparison reads both traces from disk each time.

## Desktop diagnostics (#315)

- **Generated route diffs.** A #293 suggestion is a sentence, and a trace can't be tied to the route file that made it (nothing writes the run manifest next to a trace yet, #427). So I show what to try and let the person change a copy themselves; nothing proposes or applies a diff.
- **Running the candidate.** The desktop can't start a run, so the evaluator compares two runs that are already recorded. It needs the route host (#427) to run a copy itself.
- **Weak driver assignment and approval waiting.** They need events nothing emits yet, same as under #293.
- **Writing `evaluation.json`.** I read an `EvaluationResult` from the run's directory, but no command writes one there yet.
- **Policy evaluation (Jev).** Policy invariant checks count as failed checks in the comparison. I don't show them one by one.


## #316 performance and data scale

* **macOS.** Nothing is measured in WKWebView.
* **Webview gaps.** App start and webview memory aren't measured, and medium nested and large flat weren't rerun after the event list fix. An ended run that has been quiet for 2 s is polled once a second, so the first appends after a pause can take about that long to show (docs/desktop/PERF-316.md).
* **Waterfall after an append** rebuilds the row order, so its cost grows with the run (docs/desktop/PERF-316.md). Keeping the order up to date as events arrive would fix it.
* **`Command::Projection`** still answers with the whole run, far over 1 MB at large. The app doesn't call it; the `Subscriber` reload path in `ts/bridge.ts` still names it.
* **500 visible graph nodes** were not tried: the cap is 200.
* **The #310 and #311 notes** about `list_runs` reading every run on each call, and about the first filter on a long run not being timed, are done here.

## #429 fork and send hardening (of #348)

The four `#373` items above (fork, the global lock, the socket re-check with the peer check, failing closed on managed settings) are done. Left over:

* The fork has not been run against a real Claude Code, only a stand-in replaying a captured stream. The live check of the `[busfactory]` message line is still open.
* The peer credential refusal has no test: it needs a listener of another user behind a socket of mine.
* The fork is headless and one prompt long. The reply is not kept (metadata only); `claude --resume <new id>` opens it. There is no `/fork` on the TUI.
* A socket sitting directly in a shared directory such as `/tmp` is now refused. I have not checked where a real Claude Code puts its inbox socket on every OS.

## #428 Codex sessions (phase 3a of #348)

* **No live check.** Everything about Codex comes from its docs and source and a fake daemon in the tests. Not run against a real Codex: the socket path and upgrade, the `thread/read` fields (`cwd`, `source`, `cliVersion`), that the hook `session_id` is the thread id (a fork may differ), and that trusted hooks reach the receiver.
* **Steer and interrupt are off.** Turning them on needs the live check that a second client can act on a terminal's thread, and then the same confirm, one-controller lock, audit row and rate limit that `control::send` gives Claude Code.
* **A TUI with its own embedded server** (no daemon) is not listed. That is by design.
* **`thread/status/changed`** is only picked up while the list is being asked for; `--follow` redraws on hook events and does not poll the daemon.
* **`codex queue`** is not used: it is in `--help` but not in the docs.

## #348 The other clients (phase 3b)

* **No live check of any of them.** Not run against a real CLI: the `--list-sessions` output and its empty-list wording, `qwen sessions list --json`, Kimi's index fields and lock file names, whether hooks reach the receiver, whether Gemini accepts a hook that prints nothing, and Kimi's tool call id field (I accept `tool_use_id` or `tool_call_id`).
* **Antigravity, Copilot and Cursor** have nothing until their vendors document a list or hooks that work without a terminal. Qwen is list only.
* **Live state.** Gemini and Qwen lists are saved sessions of the current project, with no way to tell which is open.
* **Fork** is #429, not part of this.

## #415 snapshots

* **Case collisions are compared by lower case only**; two names that differ in Unicode normalisation are not caught before extraction.
* **Sparse checkouts:** a tracked file that is not on disk is sent as deleted.
* **A directory that git ignores entirely** (packing `target/x` itself, say) gives an empty snapshot rather than an error.
* **`client.workspace_roots`** is the caller's check; `pack` takes the directory it is given.
* **Large snapshots:** entries are capped at 100000 on both sides with no setting for it, and the client always uploads, even when the coordinator already has the digest.

## #417 logs, results and artifacts

* **No fleet-wide disk quota.** Limits are per passenger; the total is bounded only by retention.
* **Retention is by age only**, and passenger records are never deleted.
* **A runner that loses the coordinator stops sending output for good.** The log is marked truncated; the rest is only in the engine until the service goes.
* **Artifacts are not resumable**: a broken upload starts again from the first byte.
* **A secret that can't be deleted** is retried when its attempt expires, and not after that.

## #423 driver routing and deployment docs

* **Pipes and chains are refused**, not routed.
* **Wrappers aren't seen through** (`env`, `sh -c`, full paths, scripts). See docs/depot/ROUTING.md.
* **Hooks, route checks and vendor CLIs** aren't routed.
* **No per-route queue timeout, environment or parcels.** They come from the depot config only.
* **Unverified:** the two host walkthrough on physical machines, the systemd unit, Engine 29 versions other than 29.10.1, and a routed command against a real fleet.
* **Lab only:** two buses in the approved dind lab on MARS, physical hosts not tried.
* **"Stop unconfirmed" is remembered in the coordinator process** (a bus that was not ready when the removal was asked for). After a restart the task record is the only evidence left.

## #424 depot final acceptance

Exceptions to the acceptance criteria. No follow-up issues for them; the full list with what was checked is in docs/depot/ACCEPTANCE.md.

* **Lab only.** Two buses in the approved dind lab on MARS; physical hosts not tried (owner's answer, 2026-12-08).
* **Recovery across CLI, MCP and screen:** after a killed coordinator only the CLI was checked on the lab. The screen's reconnect is covered by tests, the MCP server across a restart is not checked.
* **No live agent client** against `busfactory mcp --depot`; a scripted stdio client only (owner's answer: fixtures, live checks listed).
* **One engine.** Docker Engine 29.10.1 on x86_64. Not arm64 workers.
* **§6.1 on a real fleet:** LAN latency, real placement and recovery times, bounded memory during log handling and downloads, and client responsiveness under load are not measured.
* **Snapshot uploads have no whole-upload deadline**, only the idle one. They need a user token, unlike a passenger's parcel uploads, and `limits.max_concurrent_staging` bounds them.
* **crates/busfactory-graph-causl/Cargo.lock** was bumped by hand (serde_json, pin-project-lite): its causl source is private and a container can't resolve it.

## #318 release gate

Exceptions to #318's acceptance criteria. No follow-up issues; the live list and the next EPIC proposals are in the release decision record in `docs/DECISIONS.md`.

* **macOS:** nothing in this work ran on a Mac. The VERIFY-MACOS check was waived on 2026-12-08 and not run, so nothing about the desktop app on macOS is verified: it has never been built or opened there.
* **Real-world routes** ran on stand-ins. No real provider, no usability evidence from people.
* **Full end-to-end and regression run:** not part of this pull request. It runs once on the main tip before the cut.
* **Release readiness** is not approved yet: see the open boxes in the record.
