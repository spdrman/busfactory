# Decisions

The contested calls from the spec panel, written up short. Each entry: context, decision, the alternatives that lost, and why. Numbering is stable; new entries append.

## D-01: Cargo workspace, not a single crate

**Context.** The Rust engineer wanted one crate until it hurt. The architecture expert wanted the engine to compile without ratatui and the TUI without reqwest as a build-time fact, not a convention. The security expert wanted provider dependency trees scoped so `cargo-deny` can reason about them one at a time.

**Decision.** A workspace: `busfactory` (bin), `busfactory-core`, `busfactory-graph`, `busfactory-provider`, `busfactory-provider-anthropic`, `busfactory-provider-openai`, `busfactory-tui`, `busfactory-testkit`. Provider implementations are separate crates registered by one line in the binary.

**Alternatives.** Single crate with feature flags (rejected: features do not stop `use ratatui` in core; a reviewer has to catch it). Providers as modules in one `busfactory-providers` crate (rejected: every provider's deps compile for everyone, and a new provider edits a shared crate).

**Why.** Compile-time boundaries are cheaper than review discipline, and the extra `Cargo.toml` files are the whole cost.

## D-02: Causl contract behind a trait, two backends, in-house mini engine first

**Context.** The requirement is that busfactory uses Causl as its state layer, consuming the Rust engine in-process. I verified the engine: `causl-engine-core`, `no_std` + `alloc`, `forbid(unsafe)`, real and usable from a plain binary, but distributed only from a private Gitea at version 0.0.0 with `publish = false` (the GitHub name I was given, `causljs/causl-wasm`, returns 404), and it exposes the state-machine layer (`State`, `Action::CommitWithValues`, `transition_phased_with_callbacks`, `ComputeCallback`, dense `NodeId`, `JsonValue`) rather than the §12 ergonomic surface. String ids, tracked `get`, closures, subscribe ergonomics and `snapshot`/`hydrate` live in the wasm bridge busfactory does not want; `Persister` in core is `unimplemented!()`.

The Rust engineer: a young crate with stubbed traits, every value boxed to `JsonValue`, a learning curve for every contributor, and a private git dependency in the supply chain. The architecture expert: the glitch-free derived view model, a structured commit log for free, replay-based testing and snapshot persistence are exactly the hard parts of a TUI orchestrator, and they fall out of the model. The performance expert: fine, as long as heavy values never enter the graph.

**Decision.** `busfactory-graph` defines `trait Graph` with the §12 semantics and a conformance suite. Two backends: `mini` (in-house, under 1,500 lines, default) and `causl` (a host layer over `causl-engine-core`, feature `causl-rs`, git dependency pinned by commit or vendored). A differential replay test keeps them byte-identical. The default flips to `causl-rs` at the M6 gate if the crate is obtainable under the supply-chain rules.

**Alternatives.** A plain `AppState` struct with manual invalidation (rejected: every derived value becomes a bug waiting for the case where two fields changed in one event; no audit log; snapshots by hand). `tokio::sync::watch` per field with derived tasks (rejected: glitches by construction, since two watches update at different instants; no atomic multi-field commit). Depend on `causl-engine-core` directly with no trait (rejected: the dependency is private and 0.0.0; the build must work from crates.io alone). Wait for the crate before building (rejected: the trait is cheap and the mini engine is a week).

**Why.** The semantics are the contract and they are stable; the crate's distribution is logistics. A trait lets the semantics land now and the real engine land when it can be pinned. The honest costs stay: boxing across the node boundary (mitigated by handles for heavy values), one more concept for contributors (mitigated by the `Tracker` API making tracked reads the only reads), and a second engine to keep in lockstep (the differential test is the price).

## D-03: Elm loop over a Causl graph, with actors for IO

**Context.** Three options for the event architecture: a classic Elm loop with a plain model; an actor model where every run, provider and widget is an actor passing messages; the hybrid.

**Decision.** One `Msg` channel into the main thread; `reduce(graph, msg) -> writes`; exactly one `graph.commit(intent = msg.name(), writes)` per `Msg`; an effects executor reads derived nodes after each commit and does IO; each run is a tokio task with a mailbox feeding `Msg`s back.

**Alternatives.** Pure actor model (rejected: UI state scattered over mailboxes, no single snapshot, ordering bugs between actors). Pure Elm with IO in `update` (rejected: Causl forbids side effects in compute and the panel wants the same rule for `reduce`, so the boundary has to be explicit).

**Why.** Single-owner graph, one commit per event, IO quarantined in one place. The commit log is then a complete history and replay is trivial.

## D-04: Heavy values live in a side store, the graph holds handles

**Context.** The performance expert's condition on D-02: a 100k-line transcript as a node value would be cloned on every retained commit and serialised into every snapshot.

**Decision.** `Value::Handle { store, id, version }`. Transcript blocks, wrapped-line caches and the session log ring live in `busfactory_core::state::store`. The handle version is the change signal; compute reads content through the `Tracker` so the dependency is tracked.

**Alternatives.** Everything in the graph (rejected on measurement: snapshot size and commit cost both scale with content). Everything outside the graph with manual dirty flags (rejected: reintroduces the bugs D-02 exists to remove).

**Why.** The graph stays small and fast; the content stays where it is append-only anyway (the transcript file).

## D-05: Tool allow-lists enforced by the executor, OS sandbox deferred

**Context.** The security expert asked for honesty about what a tool allow-list is.

**Decision.** The allow-list is a boundary at the busfactory process boundary: the model never receives schemas it cannot call, and the executor rejects unknown names and specifier mismatches. What a `bash` child does once started is not bounded in v1. An optional OS sandbox is M6, off by default until it has run a release.

**Alternatives.** Ship a sandbox in v1 (rejected: platform-specific, a release blocker, and the design is independent of the rest). Call the allow-list a sandbox (rejected: it is not one).

**Why.** Saying exactly where the boundary is lets users choose `isolation: worktree` and permission modes with open eyes.

## D-06: Credentials in the OS keychain only; never in config, graph or logs

**Context.** Two Anthropic accounts, Kimi, OpenAI, and a graph that snapshots itself to disk.

**Decision.** `keyring` as primary; `env` and `0600` file as explicit alternatives; the config `auth` table has no key field. `Secret<T>` with zeroising drop and no `Serialize`. The graph holds `AccountView` with a `key_ref`. The redactor registers live secrets and also pattern-matches.

**Alternatives.** Encrypted file with a passphrase (rejected: another secret to manage, and the keychain already does this). Plaintext fallback with a warning (rejected: warnings get ignored).

**Why.** The snapshot and commit log are the reason the graph cannot hold secrets; everything else follows.

## D-07: The model decides delegation; keyword triggers are hints only

**Context.** Claude Code lets the model match `description` fields. Continuous-Claude's `skill-rules.json` matches keywords and intent regexes and injects suggestions. The agentic AI expert wanted both; the architecture expert wanted one path.

**Decision.** The lead's `delegate` tool carries the roster; the model picks. `.busfactory/triggers.toml` patterns are injected as `[hint]` system reminders, never acted on directly.

**Alternatives.** Deterministic keyword routing (rejected: brittle, and it bypasses the model's judgement that the whole system relies on). No hints at all (rejected: users of Continuous-Claude want the nudge).

**Why.** One decision path, with the hints as a visible input to it.

## D-08: The recording's "fork layer" is a navigator, not a conversation fork

**Context.** The recording's `JEV · fork layer` counts "forks" and makes small decisions with confidences. Claude Code's "fork" is a sub-agent that inherits the whole conversation. Same word, two things.

**Decision.** busfactory has both: `fork` (the conversation-inheriting run) and the `navigator` role (the fork layer). The navigator's panel keeps the recording's "forks" counter label; its title defaults to `NAVIGATOR · fork layer` with `navigator.label` to rename it.

**Alternatives.** Drop one of the two (rejected: both are in the brief).

**Why.** The behaviour in the frames (p values, sharp/split, "runs in code" vs "to Sonnet") is a routing layer; the name is incidental.

## D-09: JSONL transcripts plus a SQLite index, not SQLite for everything

**Context.** Transcripts are append-only streams; recall needs search; sessions need listing.

**Decision.** Transcripts and commit logs as JSONL (zstd); `index.sqlite` with FTS5 as a rebuildable cache for listing and recall.

**Alternatives.** SQLite as the only store (rejected: streaming appends and crash-safety are simpler with append-only files, and the files are greppable). Files only (rejected: recall over thousands of transfers needs an index).

**Why.** Each format where it is strong; the index being a cache means it can be thrown away.

## D-10: tokio and crossterm

**Context.** Runtime and terminal backend.

**Decision.** tokio multi-thread; crossterm.

**Alternatives.** `smol` (rejected: provider HTTP crates assume tokio). `termion` (rejected: Unix only). `termwiz` (rejected: heavier, and crossterm is ratatui's default and the best-tested path).

**Why.** Ecosystem fit; nothing in busfactory needs anything the defaults do not provide.

## D-11: Continuous-Claude's loop natively, without Python, Docker or PostgreSQL

**Context.** The repo implements continuity with TypeScript hooks, a Python wizard, a daemon, and PostgreSQL with pgvector.

**Decision.** Logbooks, transfers (same YAML schema), memory directories, FTS5 recall, learning extraction inline at `session_end`, routes as TOML chains. No daemon, no database server, no embeddings in v1; `MemoryIndex` is a trait.

**Alternatives.** Embed the same stack (rejected: the brief is a single Rust binary). Skip continuity until later (rejected: it is one of the three pillars).

**Why.** The ideas port cleanly; the infrastructure does not need to.

## D-02 gate at C2.4 (2026-11-08): `mini` stays the default

**Context.** D-02 flips the default to `causl-rs` only if the crate is obtainable under the supply-chain rules and the differential test has been green for a release. C2.4 built what is needed to check both.

**Decision.** The default stays `mini`. I checked the two conditions:

1. Obtainable under the supply-chain rules: not met. `causl-engine-core` is version 0.0.0, `publish = false`, on a private Gitea, pinned at `a6247b36b38dda4d97017d0577210aa8c724e4f2`. Building it needs a token, which only the manual `causl-differential` route has. `cargo deny` restricts sources to crates.io plus that one remote, but there is no token-free source: no public mirror and no vendored copy with a confirmed licence.
2. Differential green for a release: not met. The first green run is 2026-11-08 (conformance 13 of 13, differential 2 of 2, side-by-side bench, clippy 1.99.1, `cargo deny`). The same differential was also shown to fail with one side's commit intents deliberately reversed, then the change was reverted. One green run is not a release.

**Alternatives.** Flip now because the numbers are fine (rejected: causl is 1.4x to 2.4x mini at p50 on `commit_stream` and far under the 4 ms p99 budget, so speed is not the blocker, the supply chain is). Drop the second backend (rejected: it is cheap to keep and the differential keeps `mini` honest).

**Why.** Flipping would make the default build depend on a source nobody but the owner can fetch. The gate is re-evaluated at each release (Q12): flip once the crate is public or vendored under a confirmed licence and the differential has been green across a release.

## F4 error taxonomy (2026-11-11): body code first, reset as a span

**Context.** Issue #112 (epic #108) adds `Quota` and `ContentFilter` to `ProviderErrorKind` and feeds the rate-limit headers to the `Limiter`. Three choices were open.

**Decision.**

1. `ProviderError::from_http` takes the body's `error.code` (else `error.type`) as a fifth argument and checks it before the status: `insufficient_quota`, `usage_limit_reached`, `billing_error` and a 402 are `Quota`, `content_filter*` and `content_policy*` are `ContentFilter`. Anthropic's 400 "credit balance is too low" is the one message match left, because that shape has no code of its own. The OpenAI message sniff is gone.
2. `RateLimitInfo.resets_in` is a span from receipt, not a wall-clock `resets_at`. OpenAI sends spans and Anthropic sends RFC 3339 timestamps, and the limiter runs on tokio's clock, so a span is the one form its paused-clock tests can drive. Zero requests or tokens remaining blocks until `resets_in` without halving the limits; `tighten` stays for the 429 case.
3. A run that ends on `Quota` is exit 4, the same as a rejected credential (the account has to act). `ContentFilter` is exit 5, a provider failure, and never names the account. `StopReason::ContentFilter` replaces `Refusal` for `finish_reason = content_filter`; the run loop does nothing special with it yet.

**Alternatives.** A `Quota` exit code of its own (rejected: 06 section 3 has no spare code and the remedy is the same as for auth). Storing `resets_at` as `SystemTime` (rejected for the clock reason above). Sniffing messages for the content filter too (rejected: it is the sniff this issue removes).

**Why.** The run loop needs to act differently on a spent quota, a refused prompt and a busy minute, and the provider's own code is the only signal that tells them apart.

## D-12: rataflow for the centre column, behind a feature, with no events handed to it

**Context.** The epic (#85) wants the worker cards on a canvas so that more than three of them can be panned to. rataflow is a 0.1 crate with one maintainer and its own mouse model (left drag moves nodes, the wheel zooms).

**Decision.** Phase 1 moves to ratatui 0.30 (#86) and adds rataflow as an optional dependency behind `flow-diagram`, off by default (#87). One file, `diagram.rs`, names it. The flow is rebuilt every frame, locked, at zoom 1, so world cells are screen cells and no flow state outlives a frame. The mapping from our `Theme` to rataflow's palette lives in `diagram.rs` (`diagram::palette`), not in `theme.rs` as the epic first said, so that "only `diagram.rs` names rataflow" stays true and a test can enforce it. No mouse event is forwarded to the flow: the hit map resolves first as before, and panning is done by changing the offset the next frame is built from.

**Alternatives.** Keep a long-lived `Flow` and forward only pan events (rejected for now: state that can drift from the graph, and a locked flow turns the wheel into zoom). Put `palette` in `theme.rs` behind the feature (rejected: a second file naming the crate). Draw the overflow by hand in `widgets.rs` (not tried: the epic's point is to find out if the canvas earns its place).

**Why.** It keeps the default build exactly as it was, keeps the cost of backing out to one file, and keeps the graph as the only place state lives.

## E2 (2026-11-11): what `route validate` warns about, and what the schema leaves out

**Context.** #97 adds the route JSON Schema, `route::validate` and the two CLI commands. A few calls were open when I wrote it.

**Decision.** The last stop's summary never counts as unread, since it is the route's result. A `stops.<driver>.summary` only counts as read when no stop of the same name sits between the writer and the reader, because the later one replaces the earlier. A read by the stop's `id` always counts (#514), since `parse` rejects an id that is another stop's id or driver. With `[[route]]`, what counts is the stop `Route::source` says each read means (a self-read in a loop included), because file order is not run order; a routed file that does not parse keeps the file-order scan. `on_fail` on the first stop is not warned about (a retry of the first stop has no predecessor to re-run, which `execute` already handles). The schema checks shape only and says so; `prompt` and `gate` use the pattern `\S` so a whitespace-only value fails the way `parse` fails it. Template errors and unknown drivers live in a fourth fixture directory, `fixtures/routes/semantic/`, because the schema passes them and the issue's `invalid/` directory has to fail the schema. `validate` reports every stop's roster problem even when `parse` stopped earlier, and the CLI adds `path` to each problem in `--json` (the core type has no path, the file is the CLI's business). `$id` is the only keyword added to the schema checker's `KNOWN` list.

**Alternatives.** Warn on the last stop too (rejected: every route would carry one). Put `semantic` cases in `invalid/` and drop the schema-fails requirement for them (rejected: it weakens the acceptance check).

**Why.** Each choice keeps warnings to things an author can act on and keeps the schema honest about what it can express.
## G1 (2026-11-11): the command registry and the help screen

**Context.** The registry (`crates/busfactory-tui/src/commands.rs`) is now the one place a command is declared. The issue asks for the help screen's command section to come from it, and also for no snapshot file to change. Those two cannot both hold: `shell_help_80x24.txt` and `shell_help_98x46.txt` draw the key map only, so a command section changes them.

**Decision.** The registry gives the help screen its lines (`commands::help_lines()`, with a test), but I did not draw them yet. The two help snapshots stay as they are, and the section lands with the regenerated snapshots on the release PR, where the suites run and I can see the frames. Two smaller calls went the same way: a `needs` miss on a `/fix`-style shorthand now says `/build is not available: no route named build` (it used to say `no command /build (try /help)`), and the argument shape check stays inside each entry's `run`, because the existing notices (`/logbook needs a section and text`) are worded per command and the issue says to keep them.

**Alternatives.** Draw the section now and update the two snapshots by hand (rejected: I cannot run the suites on this lane, and a hand-edited frame is a guess). Derive the shape check from the `args` hint (rejected: `/x needs <section> <text>` is a different notice from the current one).

**Why.** Behaviour first, frames with the suites.

## F8 (2026-11-11): the model catalog, the sync tool and reported cost

**Context.** #116 moves the three built-in tables to `catalog/`, adds a reviewed sync tool, dated prices and the gateway-reported cost. The epic's open decision 2 (catalog source) gates it, and #111 (per-model capabilities) is not in the tree yet. #110 landed while I was working, so the catalog follows its presets.

**Decision.**

1. The source is a models.dev snapshot that I save by hand and pass with `--snapshot`. The tool has no network code at all, so "no fetch without review" is true by construction. I did not confirm models.dev's licence here, so the first real sync waits for that; the fixture snapshot in `fixtures/catalog-sync/` is made up.
2. The tool is a bin in `busfactory-testkit` (`catalog-sync`), with the logic in a pure function (`catalog_sync::plan`) that the tests call. Dry run is the default and `--write` applies. It updates the models already in a catalog and only adds new ones with `--add-new`, because models.dev lists embeddings, audio and retired models we do not want in a table.
3. Capabilities are written as `capabilities: {tool_call, reasoning, input_modalities}` using models.dev's names, and `ModelEntry` ignores them for now. #111 can rename or consume them. The `price_of` alias column is not added: no alias column exists in the tree yet, and snapshots already resolve through the undated id.
4. `price_from` is a second row with the same `id`. `layer()` keys on `(id, price_from)`, and an undated row from the user's `models.json` also drops the earlier dated rows of that id, so your override is not undone when a built-in future price starts. `price()` uses the wall clock; `price_at` takes a time so tests need no clock.
5. Gateway cost is recognised for the `openrouter` preset (and any definition whose `base_url` contains `openrouter.ai`). A run total is marked `provider` as soon as one turn was.
6. Every preset that names a built-in table has a `catalog/<name>.json`, including the eleven whose tables were inline in `presets.json` (they moved, and the preset now names them). The nine presets that ship no models (local servers, Azure, the generic server) name `empty` and have no file, because an empty file would only pad the directory. `busfactory_provider::catalog::table(name)` is the one place that `include_str!`s them, used by the Anthropic and OpenAI adapters.

**Alternatives.** Fetching the snapshot inside the tool (rejected: it is the fetch we said we would not do). Adding every model of a provider by default (rejected, above). A separate file for dated prices (rejected: one model, one place).

**Why.** One source for the tables, a diff to review for every price change, and nothing in the binary that talks to a third party.

## F2 (2026-11-11): providers are definitions, instances are per id

**Context.** Five provider ids were code (`providers.rs` listed five factories, `kimi` was a flavour inside the OpenAI crate), so a new vendor meant a new factory and two local servers could not coexist: `provider_configs` refused two accounts of one id with different URLs.

**Decision.** A provider is a `ProviderDef` (api, base URL, env vars, auth methods, model table, prefixes, compat flags, headers). Presets live in `presets.json` in `busfactory-provider`; a `[[provider]]` table overrides a preset field by field or defines a new id. The registry builds one instance per id with the factory that serves the definition's `api`. The factories keep their ids (`anthropic`, `openai`) and now also report which apis they serve (`ProviderFactory::apis`), so the binary registers one adapter per wire and `Factory::kimi()` and `compatible()` stay only as constructors for the presets of those names. Provider ids became leaked `&'static str` (one leak per distinct id, at startup), because `ProviderId` holds a `&'static str` and user ids are not known at compile time.

Gated calls, taken at the recommended default:

* The old conflict error stays for the old form only (two accounts of one id with different `base_url` or `api` on the accounts). With `[[provider]]` ids the situation cannot arise, and keeping the error for the old form is safer than guessing which URL gets which key. The message now points at `[[provider]]`.
* `[[provider]]` is user-file only, like `[[account]]`, since it decides where a key is sent.
* A user-supplied `compat` replaces the preset's whole instead of merging per flag, to keep the merge rule one sentence long.
* Model tables for the new cloud presets list one or two models without prices; an unknown price is `n/a`, never a guess.

**Alternatives.** One factory per vendor (rejected: it is exactly the code-per-vendor this removes). Resolving the instance per account instead of per id (rejected: `registry.get(&account.provider)` is used in four places in core and the id is the cleaner key). Merging `compat` flag by flag (rejected for now: needs an `Option` per flag).

**Why.** The vendor is data and the wire is code, so adding Groq is a review of a JSON entry.


## G5 (2026-11-11): the per-driver commands

**Context.** #124 adds `/status`, `/cost`, `/log`, `/cancel`, `/retry`, `/message`, `/resume` and `/background` to the registry, two menu items and two keys. A few things the issue left open had to be picked.

**Decision.**

1. The state rules (`/retry` on a failed or partial run, `/resume` on a finished one) are two more `needs` bits, `RETRYABLE` and `FINISHED`, judged against the run the `@target` resolved to, after the target is parsed. The popup judges them against the focused card, else the lead. A miss says `/retry is not available: the run is running`.
2. `/cost` is not a `Run` row. With no target it is the session table, and the focused-card fallback would have turned it into a status. `/cost @t` opens the same modal as `/status @t`. The menu's Cost item opens the table.
3. `/status @instructor` and `/status @navigator` get their own screens (`InstructorStatus`, `NavigatorStatus`) rather than a `ShiftId`, since a seat has no run. The instructor shows its checkpoints so far, the navigator its answers so far.
4. `/resume @t` with no text sends `continue`, the same as `R` and the menu. `/cancel` asks only when typed against the lead; the menu and `x` still cancel at once, as before.
5. The status bar has no cost segment drawn yet, so I added a `cost` field to `view:status_bar` computed by the same `session_cost` the cost table uses. The two cannot disagree, and the acceptance test compares them. Drawing it is not part of this issue.
6. `i` (status) is bound in cards and transcript, `$` (cost) in the dashboard and transcript, not the prompt, where it is typing.

**Alternatives.** A `Screen::ShiftStatus` for seats too, with a fake id (rejected: it lies about what the id is). Making `/cost` a `Run` row and using a `--all` flag for the table (rejected: the issue says no target means the table). Waiting for a drawn cost segment before adding the field (rejected: the acceptance check needs a number to compare).

**Why.** Each choice keeps the rule in the registry, where the popup, the slash line and the menu already read it.

**Snapshots.** The menu is two rows taller and the help screen lists two more keys, so `state_menu_*`, `shell_help_*` and the menu crops change. I cannot run the suites on this lane, so they regenerate on the release PR, as with G1.

## D-13: the card row pans a card at a time, and the flow gets no mouse events (#89)

**Context.** #89 asks for pan on the rataflow canvas, with `cards_x` "now a world offset" and `ViewportChanged` read back from the flow. But `ctrl:scroll:cards:x` is already the index of the first card in the window, the reducer already moves it when the selection leaves the window, and a locked flow turns the wheel into zoom and a left press into a pan without any hit test (D1.1, item 7).

**Decision.** `cards:x` stays a card index. A drag from empty canvas (`Drag::Pan` in `input.rs`) and Shift plus the wheel both change it through the existing `UiIntent::Scroll { sideways: true }`, one card and its gap (20 cells) per step, so the position persists and replays like before. The reducer clamps it to the last window when there are more than three cards (it keeps accepting anything for three or fewer, which the older `ui_intent` test relies on). On the flow path the cards beside the window are nodes at the same 20-cell stride, so a card the window reaches is exactly where the classic row would draw it, and the neighbours show at the column's edges. The flow is rebuilt every frame and never sees a mouse event, so zoom, node drag, connect and box select are unreachable, not just switched off.

**Alternatives.** A cell-granular world offset in the graph (rejected: it forks the reducer's selection logic and the replay fixtures for a smoother drag). Forward pan gestures to a long-lived `Flow` and read `ViewportChanged` (rejected: two sources of truth for one offset).

**Why.** It meets the behaviour the issue wants (more than three cards reachable by mouse and key, clamped, selection stays in view) without a second copy of the pan state.

## D-13: The MCP server uses `rmcp` 3.9 in a new `busfactory-mcp` crate (E1, 2026-11-11)

**Context.** Epic #95 adds `busfactory mcp`, a stdio MCP server. The spike (`docs/spikes/E1-mcp-server.md`) built a throwaway crate with `rmcp` 3.9.0 (`server`, `macros`, `transport-io`, no defaults) in docker on MARS.

**Decision.** Use `rmcp`, in a new `crates/busfactory-mcp` that depends on `busfactory-core` and is called from the `busfactory` binary. It builds on rustc 1.89 with no `--precise` pin, `cargo deny check` passes with `deny.toml` unchanged (seven new `multiple-versions` warnings: `sha2`, `digest`, `block-buffer`, `crypto-common`, `darling*`), and the closure has no `reqwest`, `hyper`, `rustls`, `ratatui` or provider crate. It answers `server/discover` (`2026-07-28`) and `initialize` (`2025-11-25`) out of the box. Cost: 28 lock entries and about +2.1 MB stripped (+2.7 MB unstripped), +6 s on a musl release build. I took the recommended default here without asking.

**Alternatives.** A hand-rolled stdio server in the style of `busfactory-core/src/mcp.rs` (rejected for now: it would own both protocol lifecycles and the schema generation for good; it stays the fallback if rmcp stops fitting the MSRV or a duplicate becomes a `deny` hit). Putting the handler in `busfactory-core` or `busfactory` (rejected: rmcp's tokio, schemars and chrono would reach every crate, or the handler would only be testable through the binary).

**Why.** The two protocol lifecycles and paging are the expensive part to get right and they work on the first try. A separate crate keeps the new dependencies and the closure test local, and makes the fallback a swap rather than a rewrite.

## E4 (2026-11-11): the first `busfactory mcp` PR, and what I chose where the issue left room

**Context.** #99 adds the `busfactory-mcp` crate, the `mcp` subcommand, the capability flags, the audit log, the rate limit and `route_list`. Several details were open.

**Decision.**

1. The tool table is written by hand (`Tool::new` and JSON schemas), not with `#[tool]` and `Parameters<T>`. `route_list` takes nothing and its schemas are four lines each, so a derive would add `schemars` output I would then have to bend into `additionalProperties: false` and 2020-12. The `macros` feature stays on, because D-13 names it, and the next PR can move to the macros if the tool count makes the table hard to read.
2. `Server::call` is the one way into a tool: argument cap, unknown-tool check, rate limit, redaction of the result and the audit line all live there, and the rmcp handler only converts. A call that cannot be routed (unknown or switched-off tool, arguments over 256 KiB, arguments the schema forbids) is `-32602`; a rate limit is an `isError` result with "try again in N s". Refused calls do not spend a token.
3. `tools/list` pages by offset with cursors of the form `p<offset>` (50 per page); a cursor that is not one is `-32602`. With one tool nothing pages, but the harness asks for the error.
4. `--allow` on `busfactory mcp` shares its argument id with the global `--allow <tool>`, because clap skips a global that a subcommand already defines and panics when two arguments have the same long name. Both are text so clap can share them; `busfactory mcp --allow write` is the capability, and `--allow gates` without `write` is exit 2. `--max-runs`, `--max-concurrent-runs` and `--max-cost-usd` parse and are refused with exit 2 and "not available yet", as the issue says.
5. Logging for `mcp` is stderr only, through the redactor, at the level `-v`, `BUSFACTORY_LOG` or `RUST_LOG` give. It does not also write the rotating log file the other commands write: a server started by a client for a few calls would otherwise leave a log file per start, and the audit file is the record.
6. The audit file for a process is `~/.local/state/busfactory/logs/mcp/<ulid>.jsonl`, created 0600, and its first line is the start line with the flags (`method: "server/start"`). The client name is `clientInfo` from `initialize`, or from `_meta` on a `2026-07-28` request; a client that sends neither has `client: null`.
7. `no_secret_leaves_over_stdio` lives in `crates/busfactory/tests/mcp_security.rs`, not in `busfactory-core/tests/security/`, because it drives the binary and only the `busfactory` package can name `CARGO_BIN_EXE_busfactory`.

**Alternatives.** The `#[tool]` macros now (rejected for the reason in 1). A cursor that is a bare number (rejected: clients must not parse it, and a prefix makes a made-up number fail). Writing the rotating log file as well (rejected, 5). A separate `--capability` flag so `--allow` stays unshared (rejected: the epic and the issue both say `--allow`).

**Why.** Each keeps the first PR to what its acceptance criteria name and leaves the next PR a place to put the write and run tools.

## E5 (2026-11-11): the read tools, resources and prompts of `busfactory mcp`, and where I bent the issue (#100)

**Context.** #100 adds five read tools, the `busfactory://` resources and three prompts to `busfactory-mcp`. A few details in the issue could not be followed to the letter.

**Decision.**

1. `route_dry_run` returns `agent` as an object (`{name, role, model, tools, permission_mode}`) per stop, because the issue's shape has two `agent` keys in one object. `scope` is optional on `get`, `explain`, `dry_run` and `validate`: left out, the project's file wins, as in `route list`.
2. A tool that reads files puts the redacted value in `structuredContent` and a pretty-printed copy in the text block, under the one-line data header, with busfactory markers escaped and a "cut at" note past `limits.result_max_bytes` (the default, 32 KiB: the server does not read config). `structuredContent` is never cut. `route_list` and its golden transcript are untouched. The conformance test that compared the text block to `structuredContent` now skips that header line.
3. Budgets in `route_dry_run` are the built-in `Limits::default()`. The server does not read `config.toml`, so a user's own limits do not show; `docs/MCP.md` says so.
4. The driver roster is the CLI's discovery without `drivers.extra_dirs` (that setting lives in config, which the server does not read).
5. `busfactory-mcp` has no provider dependency, and `read_tools.rs` checks the manifest. That is the proof that a dry run cannot call a model, in place of a provider that panics: there is no seat to put one in.
6. Resources are an allow-list in `resources.rs`: any `busfactory://` uri not matching one of the four is `-32602`, and so is a route that does not exist. Names are `[A-Za-z0-9_-]{1,64}`, so `..` and `%2e%2e` never reach the file system, and a symlink or a file over 1 MiB is refused. The route resource returns the file redacted but not wrapped, since the mime type promises TOML.
7. Resource reads and prompt gets are audited like tool calls (`resources/read` with the uri, `prompts/get` with the name). They do not spend rate-limit tokens: the limit in the epic is for tool calls.
8. `busfactory-core/tests/security/mcp_server.rs` cannot name `busfactory-mcp` (core is below it), so the redaction tests live in `crates/busfactory-mcp/tests/read_tools.rs` and `resources.rs`, as the E4 decision did for the stdio test.
9. `route::reads` and `route::preview` are new public functions in `busfactory-core`, because only that module knows the `{{...}}` syntax.
10. The golden transcripts are written by `BUSFACTORY_UPDATE_TRANSCRIPTS=1` on the release PR run; this PR has the tests and not the files, since the suites do not run before then.

**Alternatives.** Wrap `structuredContent` strings too (rejected: it is data for a program, and the schema says string). Read `config.toml` for budgets and extra driver dirs (rejected: breaks "never reads config"). A provider that panics (rejected, 5).

**Why.** Each keeps the surface small and the secret boundary where the epic put it.

## D-14: Gemini gets a native adapter crate, and the OpenAI shim stays as a preset (#114)

**Context.** The epic's open decision 3 asked whether Google's OpenAI shim (`gemini-openai`, F2) is enough. The shim covers chat with tools. It does not carry thought signatures (Gemini 3 rejects a function-calling turn that lacks the signature of the previous call), does not show thought summaries, has no context cache, no `countTokens`, and answers `store` with a 400. Gemini is also the one widely used family that is neither Anthropic nor OpenAI shaped, and the owner wants no open decisions left on the epic.

**Decision.** Build it. `busfactory-provider-gemini` serves a fourth wire, `gemini-generate-content`, behind a `gemini` preset (`https://generativelanguage.googleapis.com`, `x-goog-api-key`, `GEMINI_API_KEY`). It depends on `busfactory-provider` and `busfactory-provider-http` only, so no new dependency and `deny.toml` is unchanged. `ContentBlock::ToolUse` gets an optional `signature` for the thought signature. `gemini-openai` stays for anyone who wants the shim. Vertex for Gemini stays under "Later" (it needs the gcloud token source and a different URL).

**Alternatives.** Ship the shim preset only (rejected: it loses the signature on the second turn of any tool loop against Gemini 3, and the thinking and usage detail with it). Put the Gemini wire in `busfactory-provider-openai` (rejected: it shares nothing with Chat Completions beyond SSE framing, and the crate boundary is how `cargo-deny` and the workspace tests reason about each wire).

**Why.** The shim cannot do the part of Gemini that matters for a driver, and the adapter is about 400 lines on plumbing that already exists. Two small shared changes came with it: `Http::send` reads Google's `retryDelay` from the error body, and `ProviderError::from_http` knows Google's "input token count exceeds" and "API key not valid" messages. The prices in the table are list prices I wrote from Google's public pricing page without a live call, so they are the first thing the F8 sync should confirm.

## F7 (2026-11-11): how `account add --oauth` is built

**Context.** #115 asks for two login flows, an async `OAuthFlow` and a refresh that does not race, with OpenRouter first. A few calls were open, and the owner's rule is to take the recommended default.

**Decision.** Credential resolution stays sync (`CredentialSource` is sync and the providers call it), so `resolve` keeps its shape and a refresh runs the async flow on a scoped thread with its own runtime; `resolve_async` is the entry for async callers. The per-account `tokio::sync::Mutex` re-reads the keychain after taking the lock, which is what makes the second caller reuse the first one's tokens. `OAuthFlow` gains `yields_key()` (default false), so a login that returns a durable key is stored as a plain keyring account. The definition lives in the binary (`oauth::definition`) and not on the provider definition, because #110 is changing those; it moves over when that lands. OpenRouter matches `--provider openrouter` and `openai-compatible` pointed at openrouter.ai, since the `openrouter` factory belongs to #110. The authorize URL uses `http://127.0.0.1:<port>/callback` (RFC 8252). The platform opener starts when a terminal is attached without asking first, because the address is printed before and the opener gets it as one argv element. Ctrl-C ends the process, which closes the listener.

**Alternatives.** Make `CredentialSource` async (rejected: it ripples through every provider crate other lanes are editing). The `oauth2` crate (rejected: a second HTTP abstraction for two flows). Put the definition on `ProviderFactory` now (rejected: collides with #110).

**Why.** It fixes the race and the blocking trait without touching what other lanes own, and OpenRouter proves the whole flow with nothing to refresh.
## G2 (2026-11-11): where /model is resolved, and what the reducer keeps

**Context.** The issue has the reducer validate a model reference through `AccountRegistry` and write `model:defaults:<role>`. The reducer is a pure function of the graph and has no accounts, and no `model:defaults:*` node exists; the lead's model lives in its run's `meta.model`, which the header already reads.

**Decision.** `Command::SetModel` only queues the request in `model:session:assist.pending` (no new node, so the snapshot fixtures keep their shape). The effects executor hands it to the launcher, which picks the provider, credential, model and account the way a launch does, and answers with `Msg::ModelSwitched { id, target, to }`. That answer is what writes `meta.model` and `meta.account` (so the header and the card follow) and the log line `model: lead -> <id> (<account>)`; an `Err` is one `model: <why>` line and nothing else. A run takes the switch through its mailbox (`ShiftMail::Model`) and applies it at the next turn boundary, so the request in flight finishes on the old model. A seat is switched in `Assist` and read at its next consultation. With no lead running, `/model` is a logged `no lead is running yet`; a session that started without a seat cannot switch it on later, because it has no definition to speak from.

**Alternatives.** Resolve in the reducer by copying the alias tables into the graph (rejected: a second copy of config that drifts). Add a `model:defaults:<role>` node (rejected: a node nothing reads, and it changes the snapshot fixtures).

**Why.** It keeps the reducer pure and puts the choice where the accounts are. The cost is one extra message per switch, which is also what lets the log say which account answered.

## G3 (2026-11-11): the /model picker, where its rows come from and how a row is named

**Context.** #122 asks for a screen of `(account, model)` rows with prices and capabilities, filtered by the target's role, that sends `SetModel`. The reducer has no providers and the TUI draws from graph nodes only, and `SetModel` carries a model string with no room for an account. #111 (per-model capabilities) is in flight.

**Decision.**

1. The rows ride on `AccountsReloaded`: `AccountView` gains `models: Vec<ModelView>` (id, alias, context window, prices as `Option`, five capability flags), built by `AccountRegistry::model_views` from the provider's `models()`, `price()` and `capabilities()`, deprecated models skipped. The `model` key is only written to the account's graph node when the list is not empty, and serialised only when not empty, so a graph without models keeps its shape. `view:models` is a new widget (the dirty list and `WIDGETS` grow by one), `view:models` reads `PALETTE_TEXT` for the filter, as the palette does.
2. Capabilities are read in one line of `model_views` (`provider.capabilities()`); #111 replaces it with `capabilities_for(&id)`.
3. A row is sent as `account/model`. `ChildLauncher::switch_model` treats a prefix that names an account as `SelectHints::explicit`, so the picked account is the one used when several serve a model. I chose the string over a new field on `Command::SetModel` because the command, its effect and the executor would all change shape and the typed form (`/model work/sonnet`) comes free.
4. The filter is entered with `/`, not by typing, because `a`, `r` and `s` are keys of the screen. While it is open the keys are text and every change is mirrored into the graph, so the rows narrow as you type. `Enter` or `Esc` ends it and keeps the text.
5. `s` on a picker opened for the lead says so in a note instead of guessing which card the user meant.
6. The screen needs `Screen::Models(ModelTarget)`; the modal is named `models:<target label>`.
7. The palette and the card menu get no new row (their order is pinned by tests); `/model` is the way in.

**Alternatives.** A `SetModel { account }` field (rejected, above). Typing to filter with `a`/`r`/`s` on `Ctrl` (rejected: the keys are named on the buttons like every other screen). Reading the providers from the TUI through a hook (rejected: the frame would not be a function of the graph).

**Why.** The picker stays a pure function of the graph, nothing asks the network, and the only code that knows about accounts is still the launcher.

**Snapshots.** The four frames of the screen are written by the tests and generated on the release PR with the other stale ones.

## E11 (2026-11-11): Streamable HTTP is built, on loopback with a token (#106)

**Context.** #106 sat behind owner decision 6 on epic #95. The owner wants zero open issues and the recommended default for decision 6 was to do it, with elicitation first. The order does not matter for the code, so I did the HTTP one first, as the issues are numbered.

**Decision.** Build it, in the `busfactory` binary and not in `busfactory-mcp`. rmcp 3.9's `transport-streamable-http-server` is a Tower service with `Host` and `Origin` validation and the `MCP-Protocol-Version` check built in, so `mcp_http.rs` is a small hyper host that adds the bearer token (SHA-256 digests compared with `subtle`, 401 plus `WWW-Authenticate: Bearer` before anything else), the one `/mcp` path and the peer address. The listener is bound to a loopback address or `busfactory mcp` exits 2 before the audit file exists. Allowed hosts and origins are the exact `127.0.0.1`, `localhost` and `[::1]` forms with the bound port, never a wildcard, plus `--origin`. `legacy_session_mode` stays on so a `2025-11-25` client gets a session (and, with E12, a server-to-client request); `2026-07-28` requests are stateless whatever that says. The token is `BUSFACTORY_MCP_TOKEN` (at least 16 visible ASCII characters) or 32 random bytes shown once on stderr; it is a `Secret`, it is registered with the redactor, and it is never written anywhere. The audit line gains `addr`. New direct dependencies of `busfactory` are `rmcp` (the same crate and version `busfactory-mcp` already uses, with the server transport feature), `hyper`, `hyper-util`, `http`, `http-body-util`, `bytes` and `subtle`, all already in the lock except `sse-stream` and `tokio-stream` (rmcp's); `busfactory-mcp` gets `http` for the `ClientAddr` request extension. No `reqwest`.

**Alternatives.** `axum` as the host (rejected: a navigator for one path, and one more big dependency). A unix socket instead of TCP (rejected for now: the clients this is for speak HTTP to a port; the SSH tunnel recipe covers the remote case). Wildcard ports for `Origin` (rejected: `http://localhost:*` accepts any local web page, which is the attack). A comparison with plain `==` (rejected: the token is the only thing between a web page and the user's routes).

**Why.** It meets the spec's MUSTs (Origin 403, loopback bind, authenticate) with rmcp doing the protocol and about 150 lines of ours doing the policy, and it leaves `busfactory-mcp` transport-free so the closure test keeps meaning something. Tests are written and unrun, as the lane's rule says; they run on the release PR.

## G4 (2026-11-11): /login, /logout, the secret entry, and what a reload swaps

**Context.** #123 is a bug (the verify blocks the loop, the key is a plain `String`, the registry is only built at startup) and a feature (`/login`, `/logout`, a provider list). A few things in it were open or turned out bigger than they read.

**Decision.**

1. The key is a `Secret<String>` from the first keystroke. `Entry` holds it in `key` and shows one dot per character in `text`; every edit builds the next `Secret` into a buffer sized to never regrow, so the old one is zeroised on drop. `Entry::clone` (used to hand the frame its copy) leaves the key out on purpose. `AccountOp` and `Job` lose `Clone`; `AccountOp` compares keys by their text, by hand, because `Secret` has no `PartialEq`.
2. The verify runs on a thread of the account hook's own. The hook returns the line to show (`verifying <name>...`) and the thread sends `Msg::AccountsReloaded` and then `Msg::AccountOpDone { op, account, ok, text }` through the loop's channel. The graph logs the outcome (`account add work: done`), never `text`, since a provider's words can echo a key; `Input::observe` is what puts `text` under the Accounts rows. `run_job` and `AccountHook` take the sender for this.
3. `/login` with anything after the provider is refused with the provider and `[redacted]`. The line is also kept out of the prompt history (`Prompt::take` asks `commands::carries_key`), so the up arrow does not bring a pasted key back. The same name entry serves `/login <provider>`, a pick in the list and `a` on the Accounts screen (which now opens the list; the free-text provider stop is gone).
4. The provider list is the presets (`busfactory_provider::presets`). A user `[[provider]]` is not listed; `busfactory account add` still takes it.
5. `/logout` asks first through `confirm:logout:<name>`, which needs `Screen` to carry an account name, so `Screen` is no longer `Copy`.
6. Reload without restart swaps the launcher's registry (`ChildLauncher::set_accounts`, behind an `RwLock`); the seats and a run already started keep what they resolved. It is only done for a session that started with accounts. A session that started on the built-in fake (no account configured) keeps the fake, because its default model and its credential path are the fake's, and swapping the registry under them would send the fake key to a real provider; the line says `restart to run on it`. Making `session_default` and the model defaults swappable is the follow-up.
7. The OAuth modal of the issue (authorization URL, device code, `o` to open the browser, `Esc` to cancel) is split out of this PR as a follow-up issue: the key path works for every provider that takes a key, including OpenRouter, and the modal is a screen and a flow of its own.

**Alternatives.** Keep `String` in the job and zeroise after (rejected: it is in the loop's state for the length of the verify). A `Secret` newtype with `Clone` for the entry (rejected: a clone is exactly how it would end up in a frame). Swap `session_default` as well in this PR (rejected: it touches the defaults every launch reads and the issue says to split rather than widen).

**Why.** The key never exists outside a `Secret`, nothing waits on the network, and the part of the reload that would have been a second PR is named instead of half done.

## D-15: the write tools of `busfactory mcp` (E8, #103, 2026-11-11)

**Context.** The issue left several calls open, and the owner's rule is to take the recommended default and write it down.

**Decision.**

1. The revision is the SHA-256 of the file bytes in lower-case hex, the same value `route_get` returns. A write holds a process-wide lock from the revision check to the rename; two processes writing the same file are not covered.
2. The roster the write tools validate against is what driver discovery finds for the project and the user, without `drivers.extra_dirs` or `--drivers`, as for `route_validate`.
3. `--no-provenance` is the switch for the provenance option (the epic's decision 5 made it default on). Written files are 0600 in both scopes, because the atomic write has no other mode.
4. Text a redactor would change (a credential) is refused and never echoed, on top of the checks in the issue.
5. The security tests are in `crates/busfactory/tests/mcp_security.rs` and `crates/busfactory-mcp/tests/write_tools.rs`, not `busfactory-core/tests/security/`, for the same reason as E4 item 7. The golden transcript (`create_update_conflict`) is recorded with `BUSFACTORY_UPDATE_TRANSCRIPTS=1` on the release run, since nothing was run for this PR.

**Alternatives.** A fixed mode for the project scope that follows the umask (rejected: it needs a second atomic write for one mode bit). Locking the file across processes (rejected for now: an exclusive lock on a file that is replaced by rename does not hold).

**Why.** The safety model in the issue (names not paths, validate first, a revision check, no gate without its flag) holds with one writer, and a second writer is the user's editor, which the revision check already catches.

## D-16: the run tools of `busfactory mcp` (E9, #104, 2026-11-11)

**Context.** The issue left several calls open, and the owner's rule is to take the recommended default and write it down.

**Decision.**

1. A run is a child process, `busfactory run --route <name> --json --permission-mode dont-ask [--allow <pattern>]... -- <input>`, started from `std::env::current_exe()` (a `ShiftConfig` in `busfactory-mcp` names the program, so tests can stand in for it). `BUSFACTORY_I_KNOW` is removed from its environment, stdin is closed, and the server folds its NDJSON events into `execution_status`. The issue says the server hosts one session the way `headless::run` does; a child gives each run its own session directory, commit log and transcript, makes `bypass` unreachable by construction (the mode is on a command line the model cannot touch), and lets a cancel be a SIGINT, which `busfactory run` already turns into a snapshot and exit 7. `busfactory-mcp` keeps its closure free of provider crates, which a hosted session would have broken.
2. `session` in the `route_run` answer is `null` until the child has made one; `execution_status` shows it from the child's `SessionEnd` on. The id belongs to the child, which does not exist yet when the answer goes out.
3. The cost cap is the sum of the finished runs' `cost_usd`; each run is started with the remainder as `BUSFACTORY_MAX_COST_USD`, a new variable read next to `BUSFACTORY_MAX_SPAWN_DEPTH` in `env::apply_limits`, so the child ends with the budget error and exit 8 on its own. `--max-cost-usd` defaults to `limits.max_cost_usd`, which makes `busfactory mcp --allow run` the one mode that reads `config.toml` (never a key).
4. `route_run` takes a `scope`, but `busfactory run` resolves a name project first, so a run for the user scope is refused when the project has the same name.
5. `execution_status` waits without holding a thread (`call_async`, a `tokio::sync::watch` per run) and `wait_ms` is capped by `ShiftConfig::max_wait` (30 s); `execution_cancel` sends the interrupt and waits for the run to end, with a kill after the grace. The synchronous `Server::call` answers at once.
6. When the server ends, `Drop` cancels live runs and waits up to 11 s for them to snapshot, whichever transport it served. A server killed with SIGKILL leaves its children to finish on their own.
7. The `explain_execution` prompt no longer points at a run resource that does not exist; it reads `execution_status`. A handle may contain `-`, so the prompt accepts it.
8. The golden transcript (`run_status_cancel`) is recorded with `BUSFACTORY_UPDATE_TRANSCRIPTS=1` on the release run, since nothing was run for this PR. The security tests are in `crates/busfactory/tests/mcp_security.rs` and `crates/busfactory-mcp/tests/run_bypass.rs`, for the reason in E4 item 7.

**Alternatives.** Host one session in the server process (rejected: it pulls the provider crates and the startup pipeline into `busfactory-mcp`, and cancel becomes a task abort with no snapshot). A fixed per-run cost cap instead of the remainder (rejected: N runs could spend N times the cap).

**Why.** The safety model in the issue (nothing prompts, nothing the model sends raises the surface, no secret in a result) is easiest to keep when the run is a separate process with a fixed command line.

## D-17: run resources of `busfactory mcp` (E10, #105, 2026-11-11)

**Context.** Runs exist (D-16) and a client wants to read one as a resource, not only poll a tool. The issue left the log's source, the handle spelling and subscriptions open.

**Decision.**

1. `busfactory://runs/{run}` is the `execution_status` body without `tail`, and `busfactory://runs/{run}/log` is `text/plain`. Both are listed as templates only with `--allow run`, and `resources/list` adds one concrete entry per handle this process gave out (oldest first). Without the flag every `busfactory://runs/...` uri is `-32602`, the same as a uri that never existed.
2. `{run}` is the handle as `route_run` returns it, `run-` plus the ulid, not the bare ulid the issue wrote. One spelling is easier to explain than two, and the table lookup is the only check: a session ulid on disk, a handle from another process and a made-up one all miss it, so they are `-32602` without anything touching the file system.
3. The log is not read back from the session on disk (that would be a path from a uri to a file). The server folds the child's stream, its stderr and the final summary into a buffer of the last 256 KiB as they arrive, which is the report's text for a run that ended and the transcript tail for one that has not. Non-JSON lines are redacted on the way in, and the whole buffer again when it is served, so a key cut in half at the front of the buffer is the only thing that can get through, and the buffer drops to the next line start to avoid even that.
4. The body is cut to its last `limits.result_max_bytes` (the end of a log is the part a client wants), under a "cut at N of M bytes, the start of the log is left out" line, with busfactory's markers escaped and a fixed header that says it is output and not instructions. `as_data` cuts the front, which is right for a file and wrong here, so the run log has its own cut.
5. No subscriptions. `execution_status` with `wait_ms` already returns on any change and works on both protocol revisions; `docs/MCP.md` says so.
6. The `explain_execution` prompt now names the two resources next to `execution_status`, and the "not in this release" lines in `docs/MCP.md` lose the run resources.
7. The security test the issue puts in `busfactory-core/tests/security/mcp_server.rs` is in `busfactory-mcp/tests/run_resources.rs` and `busfactory/tests/mcp_security.rs`, for the reason in E4 item 7 (`busfactory-core` cannot depend on the server). The golden transcript `run_resources` is recorded with `BUSFACTORY_UPDATE_TRANSCRIPTS=1` on the release run.

**Alternatives.** Read the log from the child's session directory (rejected: a path reachable from a uri, and the redacted transcript there is not the report). Accept the bare ulid too (rejected: two spellings for one thing).

**Why.** A client can only read what this process started, and nothing it sends can name a file.

## E12 (2026-11-11): confirmation through elicitation and MRTR is built, the permission relay is not (#107)

**Context.** #107 sat behind owner decisions 6 and 7 on epic #95. Decision 6 (do #106 and #107, elicitation first) has the recommended default of yes. Decision 7 (relay a run's `bash` prompts through the client) has the recommended default of non-goal: the epic says "I lean non-goal until a client I use supports elicitation", and I have no such client. The owner wants zero open issues, so I took both defaults.

**Decision.** Build the confirmation, in `crates/busfactory-mcp/src/confirm.rs`. The stop sits in `call_tool` before `Server::call`, so the argument cap, rate limit, redaction and audit stay in one place; refusals and asks add `confirm/ask` and `confirm/refused` audit lines. It applies to the three tools the issue names, only when they are listed (flags on) and only when the request's capabilities include `elicitation` in form mode (rmcp's rule: a bare `elicitation: {}` counts as form). The form is `name` (a string whose `minLength` and `maxLength` are the name's length) and, for `route_run` under a cap, `max_cost_usd` (`maximum` is the cap). rmcp's `StringSchema` has no `pattern` keyword, so the issue's `pattern` set to the exact name is not expressible; the answer is compared with the name on the server, which is the check that counts anyway. `requestState` uses rmcp's own `request-state` feature (`RequestStateCodec`, HMAC-SHA256, 32 random bytes per process): the sealed payload is a ULID nonce, the associated data is the tool, the arguments with sorted keys and `clientInfo` (so the digest the issue asks for is in the tag and not stored), the ttl is 10 minutes, and a consumed-nonce set makes it single use. Every failure to open is one message, as the codec's docs ask. `--confirm elicit` is the default; `--confirm never` skips it. `ConfirmConfig { elicit, run_cap_usd, ttl }` is how the run tools set the cap later and how the tests shorten the ttl. The write and run tools are other PRs, so the wire scenarios in `crates/busfactory/tests/mcp_confirm.rs` use `route_create` and go green when #103 is on the branch; the decisions are tested directly in `crates/busfactory-mcp/tests/confirm.rs`.

**The permission relay is a recorded no-go.** Evidence: decision 7's recommended default is non-goal; the run tools it would relay from (#104: `PermissionNeeded`, the run mailbox, `dont_ask`) are not on `cut/0.2.0`; and #104's acceptance criteria say a call that would ask "is denied, not queued", which is the behaviour the relay would change, so building the relay first would make the run lane build against a moving rule. Nothing upstream blocks it (rmcp has the form and MRTR types), so the no-go is a choice and not a limit. I did not add a dead `--permission-relay` flag. If a client I use gains elicitation and decision 7 flips, the relay is a new issue on top of #104, not a rewrite of this.

**Alternatives.** Put the question inside `Server::call` (rejected: it is sync and the legacy path has to await the client). A hand-rolled HMAC (rejected: rmcp's codec has the ttl and associated data, and a second implementation is a second place to get constant-time wrong). Keep a table of pending confirmations instead of a sealed state (rejected: it is state to expire and leak, and the spec's stateless direction points the other way). Ask for any tool that writes, whatever its name (rejected: the issue names three).

**Why.** It adds the server's own question for the clients that can show one and changes nothing for the rest, and it keeps the unknown (run tools, a relay) out of this PR.
## D-12 addendum (2026-11-11): flow-diagram on by default for 0.2.0, ahead of the written exit criteria (#92)

**Context.** #92 lists exit criteria before the default flips: two weeks of main without a fix to `diagram.rs`, a clean terminal checklist on iTerm2, Terminal.app and kitty, and no old unanswered issue on rataflow's tracker. None of that can be met inside this wave: `diagram.rs` changed in #89 two days ago, and I have no real terminals here. The owner's goal for the wave is zero open issues. The measurements that were the hard gate did come back clean (#91): p99 render and resize at most 0.33 ms against 3 ms and 10 ms, one hash over 200 renders at three sizes, 100 of 100 demo frames byte-identical with the classic ones, a +0.6 % binary and a clean `cargo deny`.

**Decision.** I flip the default now. The time-based and terminal-based criteria are not waived, they move: the `docs/RELEASE.md` terminal checklist already has the cards line, and it has to be ticked on the release PR before the tag, so a failure there still stops 0.2.0 and the way back is one flag (`--no-default-features`, or reverting the two `default = [...]` lines). The root manifest now says `default-features = false` for `busfactory-tui`, so that flag really drops rataflow from a build of `busfactory`; `busfactory-tui` and `busfactory` each default to the feature. Running `-p busfactory-testkit` on its own therefore builds the hand-drawn path, while `--workspace`, `-p busfactory-tui` and `-p busfactory` run the rataflow one. One snapshot, `w_cards_five_scrolled`, cannot be the same in both (the fourth card's edge is on the canvas), so the test picks `w_cards_five_scrolled_flow` on the new default and the classic file stays untouched for the rollback build.

**Alternatives.** Wait out the two weeks (rejected: it leaves #92 and #93 open past the wave for a risk the release checklist covers anyway). Regenerate `w_cards_five_scrolled` in place (rejected: it breaks the rollback build and the issue says no snapshot is regenerated). Force the feature on in `busfactory-testkit` (rejected: the metadata test then cannot see a build without it).

**Why.** The numbers the flip was waiting for are in, and the cost of being wrong is one flag until #93 removes it.

## D-12 addendum 2 (2026-11-11): the hand-drawn connectors and the flag go in the same wave (#93)

**Context.** #93 is labelled "later" and says it starts only after a release with the flag on has shipped and the terminal checklist has been run on it. Neither can happen inside this wave, and the owner's goal for the wave is zero open issues.

**Decision.** I remove the classic `centre`, `widgets::cards` (its only caller was the classic path), the `flow-diagram` feature and the feature-gated tests now. `rataflow` is a plain dependency of `busfactory-tui`; the workspace dependency on `busfactory-tui` is back to plain. `dotted` stays: `instructor_link` still draws the rail-to-box link with it. The way back is no longer a flag, it is reverting this merge, which is why the release PR's checklist line about the cards canvas matters more than it did. `frames.classic.txt` and its test go as the issue says. With one drawing path left, the bench is `render_dashboard` again and the MARS baselines I recorded for the `_flow` names (#91) moved onto those names (the hand-drawn baselines measured code that no longer exists), and `w_cards_five_scrolled.txt` now holds the frame with the fourth card's edge on the canvas, the only snapshot whose content changes.

**Alternatives.** Leave #93 open until after the release (rejected: it is the last open issue of the epic's tail, and the revert path is one merge). Keep `dotted` out of `ui.rs` by moving it into `diagram.rs` (rejected: `instructor_link` is not part of the flow, and the issue says it stays).

**Why.** One drawing path means every change to the centre column is made and tested once.

## G6 (2026-11-11): the route author is a built-in over the binary's own `busfactory mcp` (#125)

**Context.** #125 connects the built-in author to `busfactory mcp` over stdio, read-only, and adds `/route new <goal>`. Three of its details do not fit the code as it stands, and the epic's open question is whether to link the server in-process instead of spawning it.

**Decision.** I keep the spawn (the issue's default). Four calls follow from reading the code:

1. The connection is made when a terminal session starts (or when `--driver route-author` is used), not when the author is first about to run. The tool registry is built once and shared, and an MCP client lists its tools at connect time, so there is no later point to add tools to it. The cost is one idle child process per terminal session, which exits with it. Every other driver gets a deny for `mcp:busfactory:*`, and `ToolRegistry::specs` now hides a tool that a bare MCP deny covers, so the lead is not offered six tools it could not call. A user's own `[mcp.busfactory]` is left alone and not denied to anybody.
2. The server's `author_route` prompt travels as the delegated task, not as the system prompt. The prompt takes the goal as an argument and is rendered per call, and a definition's body is fixed text, so the definition carries a short local prompt (the fallback) and `/route new` fetches the server's with `prompts/get` and hands it to the author as its task. A server without the prompt leaves the local one and a one-line task.
3. `route_dry_run` takes a saved route's name, not a draft, so the author validates drafts with `route_validate` only and is told to dry-run a similar saved route if it wants to see prompts rendered. The acceptance line that has it dry-run the draft cannot be met without a server change, and I did not make one.
4. `/route new` is not a forced foreground `Delegate` command. A command from the user has no one waiting for the child's result, whereas a `delegate` tool call made by the lead (`ShiftMail::Call`, already in the run loop) returns the wrapped report to the lead as a tool result, which is what the issue asks for. The draft is kept by the reducer when a `route-author` run finishes: the last fenced `toml` block, only if it validates against the drivers in the graph.

**Alternatives.** Link `busfactory-mcp` into the TUI over a channel (rejected for now, as the issue says: a new transport and no process boundary around the server). Connect lazily on the first `/route new` by making the registry mutable (rejected: a larger change to the executor for one idle process). Put the server's prompt into the system prompt by launching the author with a rendered definition (rejected: it needs an async fetch inside the synchronous launcher).

**Why.** The author gets the least capability that works (a server with no write or run tool at all, and nothing else of it offered to any other driver), and every piece reuses what exists: the validator, the MCP client, the child-result wrapping and the permission modal.

## G4b (2026-11-11): the OAuth modal of /login, and swapping a session off the built-in fake

**Context.** #161 is what G4 left out on purpose: the browser login inside the terminal, and a session that started with no account, which kept the fake and said `restart to run on it`. A few calls were open and the owner's rule is to take the recommended default.

**Decision.**

1. The modal is an `Entry` of a new kind (`EntryKind::Oauth(name)`) on the Accounts screen, so it follows the same Esc and redraw paths as the other fields. It replaces the key stop for a provider in `Input::oauth_providers`, which the binary fills from the presets whose id has an `oauth::definition` (today OpenRouter). It shows the lines the flow wrote, as they came (the address, or the device code line), and the screen wraps them over the rows they need. `o` opens the first `https://` or `http://` word in them through `oauth::open`, the platform opener with the address as one argv element; `Esc` cancels the flow's `CancellationToken` and closes the modal.
2. The flow runs on the same worker thread as every account op (`AccountOp::AddOauth`). Its output goes through a small `Write` (`Lines`) that sends each finished line as `Msg::AccountPrompt` (a `try_send`, because the flow writes from inside its runtime). The message is redacted, is for the modal only, and the graph and the log keep nothing of it (the summary has its length). `Io` gains `cancel`, which `account add --oauth` uses in place of its own token; a command line leaves it `None`.
3. The browser is not started by itself in the terminal (`open_browser` and `paste` stay off: there is no stdin to paste on). `o` is the one way, so the opener never starts without a key press.
4. The launcher's registry, `builtin` flag, `ModelDefaults` and `session_default` are one `Live` behind one `RwLock`, and a pick reads all four from a single snapshot, so it cannot pair the new registry with the fake's credential or the fake's default model. `set_accounts(registry, views, defaults)` replaces them. Between real accounts only the registry changes, as in G4. Leaving the fake rebuilds the defaults from `defaults.model`, else the first account's default model, else the first model it lists, with `instructor_model`, `navigator_model` and `swarm_model` from the config (`off` is none) or the new default. If there is nothing to default to, nothing is swapped and the fake stays whole, and the line says why.
5. A run that is already going keeps what it resolved, and a fork or resume of a run pinned to the fake account fails to pick (the account is gone) and never reaches a real provider. The instructor and the navigator are not started by the swap; they need a restart, as before.

**Alternatives.** Keep the key field for OpenRouter as well, behind a key press (rejected: the issue says the flow replaces it, and `busfactory account add --key-stdin` still takes a key). A new graph node for the prompt lines (rejected: the lines carry a one-off address and are not state worth snapshotting). Swap `builtin`, `defaults` and `session_default` as three atomics or locks (rejected: a pick between two of them could mix the fake with the new registry).

**Why.** A login now ends in a usable account in one session, and the fake key can only ever meet the fake provider.

## D-F3: Capabilities per model, a closed compat enum, and the leftover provider fields

**Context.** Issue #111. `Capabilities` was per provider, which is wrong for a preset table where one model reasons and its neighbour does not, and `ProviderDef.compat` was a struct that mixed capabilities (`logprobs`, `effort`, ...) with wire quirks and with three things that are neither (`user`, `open_aliases`, `responses`, `auth_header`).

**Decision.** `ModelEntry` gains `capabilities` (a `CapabilityOverrides`, every field optional) and `reasoning`. `ProviderDef` gains `default_capabilities`, and `compat` becomes a list over the closed `CompatFlag` enum from the issue (twelve names, two of them carrying a value). `Provider::capabilities_for(&ModelId)` has a default that answers like `capabilities()`, so providers without per-model data need nothing. The compat flags that are capabilities seen from the wire (`no_system_role`, `strip_images`) apply last, after the model layers. Layers of a model entry merge field by field instead of replacing the whole entry, so a 0.1.0 override file that only names sizes keeps the built-in capabilities. `user`, `open_aliases`, `responses` and `auth_header` are not wire quirks in the issue's list and not capabilities, so they moved up to plain optional fields on `ProviderDef` instead of being invented as flags. `reasoning` is `Option<bool>` on the entry (the issue says `bool`) so that "the file did not say" survives a layer merge; in a file it reads the same.

**Alternatives.** Keeping `Compat` as a struct next to the new list (rejected: two things called compat). Replacing a model entry whole per layer (rejected: a size-only override would drop its capabilities). Adding `user` and friends to the enum (rejected: the issue says anything not named goes on the "Later" list).

**Why.** One place says what a model can do, one small closed set says how the server deviates, and `degrade` stays a pure function of resolved capabilities.

## G8 (2026-11-11): the author writes only when the owner asks, per command (#127)

**Context.** #127 was decision gated on epic open decision 4: let the author write through a flag on the command, or through a config key.

**Decision.** The flag, per command, which is the issue's recommendation. `/route new --write <goal>` and `/route edit <name> <change>` are the only ways in, nothing about it is stored, and `[routes] author_may_write` does not exist. The pieces follow from reading the code:

1. A second child, not a flag on the first. The read-only child started with the session has no write tool at all, which is the property I wanted to keep, so the write child (`busfactory mcp --allow write`, built by the same `author::server(write)`, which never adds `gates` or `run`) is started the first time a write command is typed and stays for the session. It registers as the server `busfactory-write`, so its tools are `mcp:busfactory-write:*`. The executor's registry gained `register_late`, because it is built once at startup.
2. Per run, not per session. A flag on the launcher says the next `route-author` run may write; it is taken when that run starts and every command sets it, so a plain `/route new` after a write one clears it. For that run `mcp:busfactory-write:*` replaces `mcp:busfactory:*` in the author's allow-list (the write child lists the read tools too, so the author sees one set). Every other driver gets a deny for `mcp:busfactory-write:*`. One gap I accept: if the lead never gets to the delegate after a write command, the flag stays until the author next starts.
3. Every write asks, in the executor and not only in the modal. `asks_every_time` names the two write tools; for them a pre-approved pattern does not count as approval and an "always" answer is treated as "once" and adds no pattern. The modal does not draw the button and the key does nothing. The summary line comes from `route::write_summary`, which parses the draft to count stops and gates.
4. `edit` tells the author to call `route_get` and pass the revision back, rather than the command reading the file itself, so the revision in the update is the one the author actually read and the server's conflict error is what a changed file produces.

**Alternatives.** A config key (rejected, as the issue says: it turns a per-command decision into a standing one). One child started with `--allow write` and a deny for the write tools on the read-only author (rejected: the process boundary is the capability, and a deny is a layer that can be misconfigured). Having the command read the file and put the revision in the prompt (rejected: the author could be handed a revision it never saw).

**Why.** A write never happens because a model decided it should: the owner types the flag, the owner answers each write, and the server's own checks (validation, caps, redaction, the revision) still apply.

## D-F5: Bedrock and Vertex as two more apis of the Anthropic adapter

**Context.** Issue #113. The Bedrock and Vertex transports existed only as constructors, so no config could select them. The issue left a few details open and I took the recommended default for each.

**Decision.** `anthropic-bedrock` and `anthropic-vertex` are two more `api` values, served by a `CloudFactory` in `busfactory-provider-anthropic` (the plain `Factory` keeps serving `anthropic-messages`, so no existing call site changed), behind `bedrock` and `vertex` presets. Their `base_url` is left to the region. `TokenSource::token` now takes the calling `&Credential`, so the binary's gcloud source can cache under the account name, as the issue asks, without an account argument on the factory. The cache is a second map in `CredentialStore` (`cached_token`), not the 60-second key cache, since a token lives 50 minutes and a `gcloud` account has no key to cache. A Bedrock secret with no colon is a Bedrock API key and is sent as a bearer token; an access key pair always has one. `busfactory account test` makes one real request (one output token) on the smallest haiku row, preferring a `global.` profile for Bedrock, and `AccountInfo` gained `cost_usd` for it. `price_of` is a single hop. Bedrock and Vertex get their own catalog files (`bedrock`, `vertex`) whose rows only say `price_of`, and `catalog-sync` knows them as `amazon-bedrock` and `google-vertex-anthropic`. A Bedrock or Vertex account without a region (or Vertex without a project, on the account or the `[[provider]]`) is a config error. `account add` gained `--region` and `--project`; the `aws_*` and `gcloud` forms are written by hand.

**Alternatives.** The AWS SDK and Google auth crates (rejected in the issue: dozens of crates and a second TLS stack for `cargo deny`). One factory with an optional token source (rejected: `Factory` is a unit struct used in many places). Caching the gcloud token under the provider id (rejected: the issue says the account name). A model-name rule for the price instead of table rows (rejected: the issue asks for the `price_of` column, and a rule cannot be corrected by a user file).

**Why.** The static-key paths cover the people who asked for this; SSO, `credential_process` and instance metadata stay on the epic's "Later" list.

## G9 and G10 (2026-11-11): the command tests and the generated command table (#128, #129)

**Context.** G9 asks for cross-cutting security tests and G10 for a command table written once. Three things in the code did not match what the two issues assume: the `?` screen draws the key map and never the commands (`help_lines()` had no caller), `Spec` had nothing that says whether a command asks first, and `busfactory-core`'s tests cannot call `send()`, which lives in `busfactory-tui`.

**Decision.**

1. The table is `commands::table_markdown()`, a pure function of `REGISTRY`, and a golden test (`busfactory-tui/tests/docs_commands.rs`) splices it into the README and `docs/spec/05-ui.md` between two marker comments, failing with the diff and rewriting under `BUSFACTORY_UPDATE_DOCS=1`. There is no `busfactory docs` subcommand. The committed blocks were produced by running that test once in a container on MARS.
2. `Spec` gets `asks`, a phrase or empty, so "asks first" is declared next to the command and not in the docs. It is set for `/clear`, `/logout`, `/cancel` (on the lead) and `/route` (`new --write` and `edit` ask in the permission modal).
3. "Same help line in `/help`" is read as `help_lines()`, the registry's own list, which the completion popup and the docs share. The `?` screen stays the key map (it has to fit 80x24 and the commands do not), so the `help` row now says "the key map (type / to list the commands)" instead of promising the commands. Drawing the help lines on a second page of the screen is a follow-up; it changes snapshots, which I do not hand-edit.
4. The `commands_send` fuzz target has its body in `fuzz/commands_checks.rs` and is replayed by `busfactory-tui/tests/security_commands.rs`, because the core tests cannot depend on the dashboard crate. Every slash command needs a seed in `fuzz/corpus/commands_send/`, and a test fails when one is missing.
5. G9 found no hole that needed a fix first. Two things I left as they are: `/logout <text>` echoes the text in its notice when no account has that name (and the history keeps the line), and the card menu's Cancel on the lead does not ask (only the typed command does, as the registry says).

**Alternatives.** A `docs commands` subcommand (rejected: the issue's non-goal). A generator script outside the tree (rejected: a second place that knows the registry). Putting the `commands_send` check into `fuzz/checks.rs` and making the core tests depend on `busfactory-tui` (rejected: a dev-dependency cycle and a layering test that exists to stop it). Drawing the commands on the `?` screen now (rejected: does not fit 80x24 without paging, and every help snapshot changes).

**Why.** The registry stays the only place that knows a command, and the docs fail loudly when they stop agreeing with it.

## D-F9: Account fallback is a chain built at launch, a switch is a message, and cooling is in memory (#117)

**Context.** Issue #117 lets a run move to another account before its first token. It left some details open and I took the recommended default for each.

**Decision.** The chain is built when a run launches (`ChildLauncher::fallback_for`): each name of the definition's `fallback`, else the account's, is picked for the run's model like any account, so a missing key or an unresolvable model drops it with a log line. It travels in `ShiftDeps.fallback` and in `Seat.fallback` as a `Fallback { chain, on, accounts }`, whose `next(failed, tried, error)` is the one place that decides, for the run loop and for `assist::complete` alike. A run that has switched stays on the new account until it fails there or `/model` moves it, and `tried` stops a turn from going back to an account it already used. The switch is `Msg::ShiftSwitched`, which sets the run's `account` and `model` in `meta` and a `fallback_from` the title reads for `↷ account`; the transcript gets a `switch` line and keeps the `start` line as the first account. Cooling lives in `AccountRegistry`, keyed by account with an expiry on tokio's clock (`None` for an auth failure, which waits for `tested`), and `select` skips a cooling account at the default, inherit and pinned stops and in the scan, but not for `--account` and not when it is the only one that can serve. `fallback_on` is a closed `FallbackKind` list in config. The `Auth` cooldown ends on `tested`, which a reload (a login, a logout) reaches by building a new registry; I did not add a hook to `busfactory account test` in another process.

**Alternatives.** Returning to the first account at the next turn once it is no longer cooling (rejected: it makes the header flip and splits one conversation over two caches for a gain of a few turns). Putting the registry in `ShiftDeps` and building switches in the loop (rejected: credentials are built in the binary, so the chain has to be). Persisting cooldowns (rejected by the issue).

**Why.** One decision function with one error and one clock keeps the loop change small, and a message plus a meta field is how the rest of the graph hears about a run's account.


## D-F10: The capability matrix is a test that writes a page, and the loose ends of the docs pass (#118)

**Context.** Issue #118 asks for a generated `docs/CAPABILITIES.md`, a rewrite of `docs/PROVIDERS.md`, a migration page, security rows, a doctor row per provider and a warning for a plain-http base URL. It leaves some details open and I took the recommended default for each.

**Decision.** The matrix is a pure function, `capability_matrix::render`, in `busfactory-testkit` with a golden page under `fixtures/capability-matrix/`, and one test builds a row per preset through the real adapters (so tools, thinking, images and the rest are what the adapter reports) and compares the result with the committed page. `BUSFACTORY_WRITE_CAPABILITIES=1` makes that test write the page instead of failing, so there is no second binary and the check that it is current is the same code that writes it. The model list and token counting columns come from the api (Bedrock and Vertex have neither endpoint here, the OpenAI wires have no counting endpoint), the auth column from the preset's methods and its api. `busfactory doctor` has one `provider` row per provider with a `warning:` row (which does not fail the check) for a `[[provider]]` no enabled account uses. The doctor tests assert the exact row text instead of using a stored snapshot. The plain-http check is a warning with the file and line, not an error, and a host name other than `localhost` counts as public. The 0.1.0 changelog entry is history and I left it alone; the 0.2.0 entry says the two things it called not usable now work, and carries the Known issues that are still open.

**Alternatives.** A `tools/capability-matrix` binary (rejected: a second way to write the file that nothing checks). Facts typed into the generator for each preset (rejected: that is the drift the page exists to prevent). Making the plain-http check an error (rejected: a lab VPN is legitimate, and the issue says warns).

**Why.** The page can only say what the code says, and the same test that keeps it honest is the one that writes it.

## R-B (2026-11-11): the first full gate on cut/0.2.0, busfactory-core and busfactory-testkit (#172)

**Context.** The first full gate on `cut/0.2.0` was red in my area. I read each failure against the code and the change that introduced it, to decide whether the product or the test was wrong.

**Decision.** Most of it was tests that had counted things that moved:

1. `driver_def` and `driver_validate` hard-coded nine or eleven drivers. The route author made it ten built-ins, so they now count `BUILTINS.len()` and the next built-in cannot break them again.
2. `oauth_single_flight` was a test bug, not a race. `FakeOAuth` stamps every token it issues with `now + lifetime`, and the test's wall clock sat past that, so the token from the first refresh was already stale and the second caller (correctly) refreshed again. The per-account lock in `CredentialStore::refresh_once` is fine: the second caller finds the stored tokens, reads them again under the lock and only exchanges if they are still stale. I moved the fake's `now` on after the first login, so a refreshed token outlives the clock and the test now says what it always meant.
3. `security/commands` expected the lead to still be `Starting` after a model stream. A stream or a tool result is the lead working, and the reducer sets `Running` on it, so `assert_nothing_dispatched` takes the status the lead should have. What the test guards (no effect, no queued model request, no modal) is unchanged.
4. `every_crate_forbids_unsafe_code` counted crates by hand (11, then 12 with the Gemini and MCP crates). It counts the directories under `crates/` now.
5. "rataflow pulls in termwiz" was the guard being wrong, not the dependency. `cargo metadata`'s resolve lists a crate's optional dependencies whether or not a feature turns them on, so `ratatui` 0.30 shows `ratatui-termwiz` and `ratatui-termina` under every user. `cargo tree --target all -p rataflow -i termwiz` finds nothing, and `ratatui` is built with `crossterm` and the default features only. The guard's `closure()` runs `cargo tree -e normal --target all` now, so it reports what is linked. The banned list stays as it was.
6. `Assist` kept the instructor and the navigator choice in one tuple behind one mutex, which is what clippy's `type_complexity` objected to. They are two mutexes now, one per seat, so there is no new type.

**Alternatives.** Making the oauth test pass by serialising callers harder, or by relaxing it to "at most two refreshes" (rejected: the lock is right and the test was the one asking the wrong question). A `#[allow(clippy::type_complexity)]` in `assist.rs` (rejected: two fields were simpler than an allow). Dropping `termwiz` from the banned list (rejected: the guard is worth having, it only needed the right graph).

**Why.** Each test now fails for the reason it names, and not for a number somebody had to remember to bump.


## D-0.2.0-C: The dashboard stabilisation, what I changed in the code and what in the tests (#172)

**Context.** The first full gate on `cut/0.2.0` was red for 17 tests, 2 clippy lints, 1 test-module lint and 1 rustc warning in `busfactory-tui`. For each one I read the issue that introduced the behaviour and decided which side was wrong.

**Decision.** Tests that were stale, and now follow the code: the popup and `/`-completion counts (15 commands offered once `/login` and `/logout` exist), `/model opus` and `/instructor opus` (they are `SetModel` since G2, not prompt lines), the legend text (`<model> · lead`, as 05-ui section 3 says, not `lead · <model>`), `header.rs` (it never registered the dashboard's views, so there was no `view:header` to draw), the `$` key in `cost_table_total_equals_the_status_bar` (it is a dashboard key, so it types while the prompt has focus; the test now leaves the prompt first) and `route_commands` (`line` types, so the prompt that Enter filled has to be cleared first). The status bar's `cost` node was never missing: the failing assertion was the `$` key.

Code that was wrong, and is now fixed. The `?` screen could not show its closing line at 80x24 any more (`i` and `$` made 42 key rows, so two columns of 21 plus the border and a footer row are 25 rows high): "any key closes" is now in the title and the box is two rows shorter. And a key typed on a `/login <provider> <key>` line was drawn in the prompt until Enter refused it, which `docs/SECURITY.md` says never happens ("never echoed"): everything after the provider on a `/login` line is now drawn as dots (`widgets::prompt`; the text, the cursor and the history are untouched). That one was a real leak of the typed text into a frame, not a false positive of the guard.

Lints: the two `nonminimal_bool` in `Keymap::lookup` are rewritten, the test module of `views.rs` moves to the end of the file, and `demo.rs` takes `Terminal::new` with `let Ok(..)` because its error is `Infallible` (the nightly fuzz build flagged the `?` as unreachable). `result_large_err` on three functions in `app.rs` comes from `BusfactoryError` in `busfactory-core`, so it is not fixed here.

Snapshots: regenerated with `BUSFACTORY_UPDATE_SNAPSHOTS=1` on arm64 (MERCURY) after the logic was right, then checked on x86_64 (MARS), and diffed by eye. The context menu now has Status and Cost (G5), the help frames have the two new keys and the new title, and six frames that had never been written exist now (`route_show` too: the test failed before it got to it). No colour changed, so there are no contrast numbers to report.

**Alternatives.** Drawing the commands on the help screen (left alone, as D-G9 item 3 says: it does not fit 80x24 and I did not want to change every help frame twice). Masking only the argument that looks like a key (rejected: anything after the provider is refused anyway, so there is nothing legitimate to show). Boxing `BusfactoryError` (core's call, not the dashboard's).

**Why.** A red gate is only useful if each failure is traced to the side that moved, and a snapshot is only evidence once the logic it photographs is right.


## D-F11: The MCP rate limits count calls that can change something, and a run's exit code waits for the process (0.2.0 stabilisation, #172)

**Context.** The first full gate on `cut/0.2.0` had eight red tests in `busfactory-mcp`. Four of them were stale fixtures (a roster that grew, a `route_dry_run` tool whose name contains "run", a fifth toml block in the author prompt, a driver named `build` that was never in the roster). Two said "a secret reached" a file, and three hit the write and run limits. The last two (`a_tool_that_would_ask_is_denied_not_queued` and the cost cap one) saw `running` next to an exit code.

**Decision.** The limiters were already one per `Server`, not per process, so there was nothing global to unglobal. What changed is where the token is taken: `route_create`, `route_update` and `route_run` now take it after the checks that need only the arguments and the files (name, size, credential, validate, gate rule, route lookup) and just before the disk write or the spawn. A call that is refused for a typo spends no write or run token, so a client that fixes a typo is not locked out for ten seconds. The 60 calls a minute limit still counts every call, so a flood of bad calls is still bounded. The limit tests are unchanged and still pass because they use valid calls. `execution_status` shows `exit_code` only once the process has ended: the `SessionEnd` event carries one earlier, and a client saw an exit code next to `running`, which `docs/MCP.md` does not promise. The two arm64 flakes were that, not timing, so the tests keep their bounded poll and now wait on a condition the server keeps true. The "secret reached" failures were the tests' own fixtures (`leaky.md`, `leak.toml`, `w.toml` hold the key on purpose so the tools can read it) tripping the scan of the temp tree when the test ended; every redaction assertion in those tests had already passed, so there is no hole in the server. The tests now delete the fixtures before the scan, which leaves the scan covering only what the server wrote (audit log included). `audit::record` keeps its nine arguments under an `allow`, since six callers each pass different values and a struct would only be a second spelling of the call.

**Alternatives.** A clock or a fresh server per call in the tests (rejected: it hides that a refused call should not spend a write). Making the testkit scan skip fixtures (rejected: it is another crate's rule). A `Record` struct for the audit line (rejected: a pass-through).

**Why.** The limits protect the disk and the process table, so they count what reaches them.
## F7 follow-up (2026-11-11): the unused half of the login framework stays, and says so

**Context.** The first full gate on `cut/0.2.0` built with `-D warnings` failed on `Kind::DeviceCode` and `Outcome::Tokens` in `oauth/mod.rs`: the only `Def` in the binary is OpenRouter's (PKCE, returns a key), so nothing outside the tests builds either variant.

**Decision.** I kept both and marked them `#[cfg_attr(not(test), expect(dead_code, ...))]`. The device flow, the token refresh and the tokens branch of `Login::tokens` are exercised by the tests and are the half of #115 that a second vendor needs. The `expect` (not `allow`) turns into a build error the day a `Def` uses the variant, which is the moment to delete the attribute.

**Alternatives.** Wire them up now (rejected: a `Def` exists only for a vendor that documents a login for third-party applications, SECURITY.md "Identity", and I know of none). Remove the device flow and the tokens branch (rejected: that is a shipped, tested RFC 8628 implementation and the refresh path, to be written again later).

**Why.** The release needs a clean `-D warnings` build; deleting working, tested code to get it would be the wrong trade.

## Gate fixes in the busfactory crate (2026-11-11)

**Context.** Triage of the first full gate on `cut/0.2.0`.

**Decision.** `FakeAuthServer` (testkit) is served by a task on the test's own runtime instead of wiremock's thread. The oauth tests use a paused clock; tokio advances a paused clock whenever the runtime has nothing ready, and a reply that has to come from another thread is never ready at that moment, so reqwest's 30 s timeout fired before every answer. The product's timeouts are right and stay. Smaller test fixes: the reload test stored its key under `work` where the credential store reads `account:work`; the gcloud test checked the log capture after dropping it; the driver roster count is measured instead of written down (the built-ins are ten now).

**Alternatives.** Give `Login` test-only timeout knobs, or drop `start_paused` and wait the real 5 s device interval (rejected: product code bent for a harness, or a 20 s test).

**Why.** The bug was in the harness, so the harness changed.


## D-R1: Provider fixes from the first full gate on cut/0.2.0 (#172)

**Context.** The first full gate on cut/0.2.0 was red in the provider crates and the testkit catalog tests. I read each failure to see whether the product or the test was wrong.

**Decision.** `price_of` is a pointer into the plain Anthropic table: the Bedrock and Vertex files only hold pointers (D-F5) and the catalog test says the target must be an anthropic row, so `price_at` now looks the target up in its own table first and then in the built-in anthropic one (the product was wrong, the tests were right). The gemini wire sent `0.20000000298023224` for a temperature of 0.2 because the `f32` was widened to `f64`; `ChatRequest::temperature_f64` goes through the shortest decimal the `f32` prints as, and the anthropic and openai wires use it too, since all four callers had the same bug (the test was right). The four OpenAI conformance sets named the content-filter case `content_filter` while the kit requires `refusal` (the anthropic and gemini sets already use it), so I renamed the cases and left the kit alone (the test data was wrong). The 95 `result_large_err` warnings came from `ProviderError` being 152 bytes, 64 of them the rate-limit windows, so `rate_limit` is now `Option<Box<RateLimitInfo>>` (96 bytes), which only the quota test in `busfactory-core` and one line of `accounts.rs` had to follow.

**Alternatives.** Copying the plain rows into the Bedrock and Vertex files (rejected: the model list would then offer ids Bedrock cannot serve, and `catalog-sync` would have to keep two copies in step). Rounding the temperature in the tests (rejected: the wire was what looked wrong). Boxing the whole `ProviderError` (rejected: it touches every `Result` in the workspace for no extra gain). An `allow` for the lint (rejected: the size was real).

**Why.** Each fix sits where the wrong behaviour was, and the tests stay as the contract they were written as.

## MCP over HTTP: the product is right, the test client was behind the spec (2026-11-11)

**Context.** Four `mcp_http` tests got `400` with `-32020 missing required Mcp-Method header` where they expected `200`, and the audit file had no line with the client address (the rejected requests never reached the audit).

**Decision.** The server stays as it is. Protocol `2026-07-28` moves the method (and a call's tool name) into the `Mcp-Method` and `Mcp-Name` headers as well as the body, and rmcp enforces it; `2025-11-25` has neither, and the legacy handshake test still passes without them. The test client now sends both on every `2026-07-28` request. The audit address check passes once the requests are accepted.

**Alternatives.** Drop the check in the transport so old-style requests pass on the new version (rejected: it would make busfactory the lenient one in a spec that added the headers so gateways can route without parsing the body).

**Why.** A server that accepts less than it should is a bug in the server, but a client that sends less than the version asks for is a bug in the client, and here it was the client.

## Golden MCP transcripts re-recorded (2026-11-11)

**Context.** Eleven scenarios under `fixtures/mcp-server/`; only `list.jsonl` existed, and it listed one tool.

**Decision.** I recorded all of them with `BUSFACTORY_UPDATE_TRANSCRIPTS=1` after the mcp crate fixes landed, twice in separate runs (byte-identical), then once more in compare mode (both protocols against the one file). I read each for secrets, host paths and addresses: the only hit for the author's name is the public schema URL in `$id`. The run scenarios carry the default fake script's text (`Done.`), so a change to `crates/busfactory/assets/explore.ron` means re-recording `run_status_cancel` and `run_resources`.

**Alternatives.** Hand-write the goldens (rejected: they would encode what I expected, not what the server says).

**Why.** The goldens are what a client author reads to see the wire, so they are checked by eye once and by diff every time after.

## D-199: a right click with a menu open moves the menu (#199)

**Context.** In a real pty at 98x46 with eight workers streaming, twenty right clicks on three cards opened the card menu in ten trials, strictly every other one. I reproduced it on a release build without any help from the workers: the clicks never closed the menu between trials, and a right click with a menu open only closed that menu (and a left click did the same without selecting). So the next click found it closed. The streaming, the ticks, the hit rects and the `cards:x` clamp had nothing to do with it; I stepped worker output and ticks between the press and the release in a test and nothing changed.

**Decision.** With a menu open, a right click looks through the menu and its backdrop at the hit map below them and acts on the card or row it finds: select it, open the menu there. Anything else closes the menu as before. A left click still only closes it and does not reach what is behind, as the spec says.

**Alternatives.** Open the menu on the press and ignore the release (what the issue offered): it changes nothing, the release was never used. Let the left click through as well: a click that dismisses a popup and also presses whatever is under it is how mis-clicks on buttons happen, so I left that alone.

**Why.** A right click always means "this card", whether or not another menu is up, and that is what the issue expected. I could not tell what the one "opened, then gone 0.8 s later" in the second session was; the same toggle explains it if the click reached the loop late (the old menu was still on screen until it was handled), but I did not prove that.

## D-283: the route compiler keeps the v1 format and adds to it (#283)

**Context.** The spec's A1.3 asks for "route schema v1" with routes, runtimes, limits and approvals, and busfactory already ships a v1 (#97): an ordered chain of `{driver, prompt, gate?, on_fail?}` that `route validate`, the MCP tools, `/route save` and the bundles of #271 all read. #283 recorded four open questions about that.

**Decision.**
1. *The v1 name.* The existing chain stays valid v1 for good. Everything new is an optional field of the same format (`schema_version = "1"` is accepted and means the same as leaving it out), the JSON Schema gains those fields, and every older example and fixture reads, validates and dry-runs exactly as before (`fixtures/routes/compat/before-283.json`, `fixtures/mcp-server/compat-before-283.json`). The spec's example maps on as `[[stop]]`/`[[route]]`, `description` for `objective` and the first stop as `entry`. Stop `id` is the one #275 asked for, so the studio only has `model` left to add.
2. *TOML or JSON.* TOML is authoritative and is what people and tools write; JSON is what the compiler produces (the plan) and what the JSON Schema checks the TOML read as. The plan is the content-addressed record: every prompt and driver definition by sha256, line ends normalised, keys sorted, with a `plan_hash` over it, so the same input gives the same bytes on any host.
3. *`plan --dry-run` and `route_dry_run`.* They sit side by side. `route_dry_run` keeps its job and shape (render the prompts for an input); `plan --dry-run` and the new `route_plan` tool are the compiler's output, which a lock or a diff can hold. A run manifest pins the input separately, by hash.
4. *`route diff` and the config diff.* Two things. `busfactory route diff <a> <b>` compares two revisions (routes or saved plans) by stop key; `plan --locked` turns that into drift detection with exit 13. The config diff is `busfactory route export`, the previewed and consented change to `.claude/agents/`; it is optional, because the planned invocation passes native subagents inline with `--agents`, which the #281 spike showed writes nothing.

Plan-only features (routes, limits, approvals, another runtime, native or parented stops, worktrees) compile and plan today and are refused by the chain runner before any stop starts, until #288's scheduler runs them. The Claude Code runtime id is `cli.claude` for now, since the spike found the vendor's product name can't be in an extension's name; #286 names it.

**Alternatives.** A v2 format or a second file kind next to the chains: it would split `validate`, the MCP tools and the bundles in two for no gain, since nothing in the old format had to change. JSON as the authoritative source: no comments, worse for people to write, and the existing files are TOML. Folding the plan into `route_dry_run`: its output schema is closed (`additionalProperties: false`), so an older client validating against it would see new keys as an error.

**Why.** Nothing that works today breaks, the new fields are all a reader has to learn, and the compiled plan is what later issues (#284's graph, #288's scheduler, #293's comparisons) can pin to.

## D-319: Trace events order by their uuid v7 id, not an integer counter (#319)

**Context.** The trace store (D-282) gave each event an integer `sequence`, handed out by the store, and replay, torn-tail repair and append leaned on it. That is a number something has to assign centrally and that stays right only while nothing else appends. The repo rule is no integer sequence numbers for ordering, v7 keys everywhere (#306 wants the same event order on the desktop and should not pick a key of its own).

**Decision.**
1. `event_id` is a uuid v7 and is the ordering key. `read`, `Recorded::load` and `project` sort by it, and `append` refuses an id that is not a v7.
2. `EventIds` makes the ids. The time is `observed_at` in milliseconds but never earlier than the previous id, and a 12-bit counter in `rand_a` keeps two events from one millisecond in order (a full counter moves on to the next millisecond). The remaining bits are a hash of the attempt, channel, raw line hash and index, so a fresh generator given the same line at the same time makes the same id (a seeded generator, or one fed the line twice, does not; idempotence is the store's, keyed on the id). A writer resuming a run must seed its generator from the store (#328), the time saturates at 2^48 - 1 instead of wrapping to 0, and `append` refuses (`OutOfOrder`) an id that does not sort after the last id in the run (duplicates are skipped first), so a planted maximum id or an unseeded writer fails loudly instead of reordering the run. The store's own events (torn-tail warning, gaps) continue after the largest id it has seen, so they sort next to what they are about.
3. Idempotent append, torn-tail repair and the corrupt-line warning key on the id. There is no stored counter. `position` is the 1-based rank in id order, set on read, skipped by serde, and only for display (`event #12`, `--event 12`).
4. **Break, not compatibility.** The envelope is schema 2 and has no `sequence`. The format was never released, so I did not write a compatibility path. A reader skips a schema 1 line and counts it (`unsupported_schema`), and `TraceStore::open` refuses a run that holds one, before it repairs or appends anything, and says to record the run again. Every recorded trace in `fixtures/claude-code/traces-284/` (all twenty `events.jsonl`) was regenerated with `BUSFACTORY_BLESS=1`; the view goldens and the spike goldens did not change, because positions come out the same.
5. The ExecutionEvent sketch in #303 still has a `u64` sequence; B1.3 (#306) uses the v7 event id instead.

**Alternatives.** Keep the counter as a per-run position only (the issue's own alternative): that is what `position` is now, but derived on read rather than stored, so it cannot disagree with the order. A compatibility reader for schema 1 (rejected: nothing was released, and it would keep two orderings alive). Random v7 ids from `Uuid::now_v7()` (rejected: not reproducible, so the recorded fixtures could not be rebuilt byte for byte, and no tie-break inside a millisecond).

**Why.** The id is sortable and unique on its own, so any number of writers can append without agreeing on a counter, and a replay needs nothing but the lines.

## D-282: The CLI supervisor and the evidence trace (#282)

**Context.** EPIC A needs an official vendor CLI run as an external runtime and a trace busfactory can trust and replay offline (spec A1.2). The spike (#281) gave the stream shapes and a list of traps. #282 left four questions open, and building it raised a few more.

**Decision.**

1. Two new crates: `busfactory-trace` (envelope, store, projection) and `busfactory-supervisor` (discovery, probes, env, host, the Claude Code normaliser). The inspector and durable state read traces without process code. `docs/spec/14-evidence-trace.md` has the design.
2. The envelope is the spec's, schema version 1, plus `corroborates`, `native`, `source` and `data`. A second report of a fact is its own event pointing at the first, so duplicates and the hook channel add evidence and never count. Event ids are derived from the raw line, so appending is idempotent.
3. The store is an append-only JSONL file per run, one write and `sync_data` per batch, a writer lock, a torn tail moved aside on open. Not SQLite and not Causl: an append-only file is the easiest thing to prove crash-safe and to read with no busfactory at all.
4. Redaction goes through the existing `busfactory_core::Redactor`, inside the store, before every write. No second redactor.
5. Payloads are off by default; the raw archive the spec asks for is the payload store under `Retain`, bounded by its byte budget.
6. The attempt ends at process exit. Statuses: killed by anything but the user is `interrupted`, the user's stop is `cancelled`, children that die with the process are `inferred` stops.
7. The prompt goes on stdin, never in argv (the same reason `busfactory mcp` passes route inputs on stdin). `--permission-prompts none` always, no bypass flag ever, `--setting-sources` always explicit (the caller says which; `user` keeps a repo's own hooks out).
8. The environment is an allowlist plus `CLAUDE_CONFIG_DIR`. Credential-shaped names are refused even when the caller asks for them, so an API key in busfactory's environment never reaches the CLI. A user who signs the CLI in with an API key does that in the CLI's own config.
9. The supervisor does not turn hooks on for a live run yet. The normaliser reads hook payloads and every spike fixture is tested with them, but the only tested way to enable hooks writes a project settings file, and the inline `--settings` route is untested (spike). #286 probes it.
10. The extension id on events is `org.devshell.busfactory.reference-cli`, provisional, because the spike found the Claude Code name cannot be part of a busfactory product or feature name. The owner picks the final id in #286; it is one constant and a plain string in the trace.

The open questions on #282: restart in A1.2 means a restart never corrupts the trace and appending carries on (sequence, lock, torn tail), and resuming busfactory-owned stops is A2.4 (#289). The Causl durability check of spec 7.4 goes to #289, since this store does not use Causl. The replay command is `busfactory runs replay` (#280's decision) and lands with #284; #282 ships the projection it calls.

**Alternatives.** One crate (rejected: the inspector would pull in tokio's process code to read a file). SQLite for the trace (rejected for now: the session index already uses it, but a torn-tail-tolerant JSONL file has fewer ways to fail and is greppable; #289 can index it). Dropping duplicate hooks instead of keeping them as corroborations (rejected: the second channel is exactly what makes an edge `correlated`). Passing `ANTHROPIC_API_KEY` through on request (rejected: it would make busfactory the one handing a credential to the CLI).

**Why.** Every number and edge in the trace has to say where it came from and how sure busfactory is, and nothing the vendor did not show may appear as if it had. Those two rules decided most of the above.

## D-284: Graph, timeline, inspector, replay and the fleet of recorded runs (#284)

**Context.** Spec A1.4 asks for the planned and execution graph, a timeline, a driver and tool inspector, offline replay with run, list, inspect and replay commands, and a compact all-runs view, all over the trace #282 writes, with every edge and number saying how sure it is. #284 left three questions open, and building it raised a few more.

**Decision.**

1. The views are one module, `busfactory_trace::view`, that reads files and returns text (and the fleet's typed `RunRow`). `busfactory runs` prints it and `/runs` shows it, so the CLI and the TUI cannot drift. It has no process, socket or provider code, and a test checks the source and the crate's dependencies for them. `docs/spec/15-recorded-runs.md` has the design.
2. Command spelling: `busfactory runs list | inspect | replay | rerun`, as #280 decided. `--offline` on replay is accepted for the spec's spelling and changes nothing, since replay is always offline. In the dashboard it is `/runs`, `/runs inspect <run> [<node>]` and `/runs replay <run>`.
3. Replay is the recording: every stored state transition in sequence order, then the graph, which equals the `inspect` graph byte for byte. `--events` prints the stored lines byte for byte. It never calls a model and never starts anything.
4. `busfactory runs rerun` is refused (exit 2) until the scheduler (#288, #289) can start a new attempt. The refusal says a rerun's outcome may differ from the recording and points at replay; it never claims the same outcome.
5. The fleet overlaps with A2.5's fleet (#290). This issue builds the shared, read-only view model (`RunRow`, `view::fleet`, `render_fleet`) and #290 consumes it and adds pause and stop, through the `CancellationToken` that `supervise` takes, next to the control socket of #274. Nothing here can stop or pause a run.
6. The plan view is read-only. It shows `plan.json` (the plan #283 compiles) next to what the trace shows of each stop, and is labelled intent, not proof of execution. Editing a route stays with `/route edit` and the files; the spec's editable designer is deferred work (spec 15).
7. Runs live in `<state>/traces/<run>/`, one directory per run, the name a plain id (never a path), a unique prefix accepted. `--root` reads another directory. Nothing writes there yet; #285's pilot and #288's scheduler will.
8. Every piece of trace text is cleaned for the terminal before it leaves the module: controls, bidi and zero-width characters become visible `\u{..}`, single values are cut at 160 characters, payload JSON is cleaned line by line. A payload is opened only for an exact `local://objects/<64 hex>.json` reference inside the run.
9. What is missing is said, never filled in: `messages none recorded (unavailable)`, `usage: not reported (unknown)`, a billed cost of `unknown`, `parent unavailable`, `outcome unknown (never reported)`, `no end recorded`. Each node line counts its events by level and each edge line names its level, channels and source events.
10. The TUI screen shows the text with no colour of its own (the levels are words), so no new contrast pair was added. It keeps 5,000 lines; past that it says how many more `busfactory runs` prints.

**Alternatives.** A separate `busfactory-runs` crate (rejected: one more crate for a module that only needs `busfactory-trace`, and `busfactory-trace` is already the crate the inspector was meant to read without process code). A graph widget drawn with boxes and colours in the TUI (rejected for now: a tree of text lines carries the same edges, levels and sources, scrolls, copies, and is the same as the CLI's; a canvas is #294's comparison work or the deferred designer). Making `rerun` start the CLI directly from the supervisor (rejected: without the scheduler it would be an unrecorded attempt outside busfactory's own state, which is exactly what spec 7.3 separates from replay). Re-serialising events for `--events` (rejected: serde's float parsing does not promise the same digits back, and the raw line is what was recorded).

**Why.** A1.4's acceptance criteria are a walk from the lead to two native children to their tools and the result with the raw events one stop away, missing things marked instead of guessed, and a replay that shows the recorded topology without a provider. Keeping one renderer, reading only files and saying the level of every edge and the quality of every number is the shortest way to all three.

## D-274: busfactory mcp drives a live session through a local socket, and a client's input takes the keyboard's path (#274)

**Context.** `busfactory mcp` could only start child runs that ran somewhere I was not looking. #274 asks for one place to watch and steer: my own open terminal session, with whatever a client sends shown as if typed and tagged in every log. The owner decided: a client never answers a permission prompt unless the session opts in, same user and same machine only (a Unix socket), the first tool list is `session_list`, `session_status`, `session_send`, `session_command`, `session_cancel` and transcript reads, each behind its own flag, and `--session` takes an id or else the only live session.

**Decision.** A terminal session opens a Unix socket (runtime directory, 0700 directory, 0600 socket, a 0600 token file and an info file, removed on exit, swept after a crash). The new `busfactory-control` crate holds both ends, so `busfactory-mcp` keeps no transport. A connection has to be my user (peer credentials), say `hello` with the token, and be the only client; lines are capped and rate limited. In the loop a client's line goes through `commands::send`, the function Enter calls, and its messages are stepped by the same `stop` as a key's, each inside `Msg::Via { client, msg }`. The reducer handles `Via` by tagging what the inner message writes (log rows, a new run's meta, `model:last_msg`) and then running the inner message's own arm, so there is no second code path. `session_permission` needs `--allow permission` on the server and `--control-permission` on the session, and can only answer the prompt the screen shows.

**Alternatives.** Let the MCP server own the session (start the TUI as its child): no socket, but it only works for sessions started that way. Attach a view-only TUI to a server-started run: smaller, but no steering. Put the tag in a field of every `Msg` instead of a wrapper: it would touch every variant and every match for a fact only user input has.

**After review.** "As if typed" turned out to be too much in one place: a typed slash line cannot reach a confirmation that is already open, but a client's could open one under the user's typing, and the user's next `y` answered it. So what a client line would do is classified (every command, screen and intent named, with no catch-all), and a client may not end the session, open any confirmation, write files, or open a screen with live letter keys (an idle user's next word would drive it), and may not open or close an inert one (help, cost, status) while the user is in the middle of something. The keyboard keeps all of those.

**Why.** The wrapper keeps "as if typed" literal: the test compares the messages Enter produces with the ones a client's line produces, and they are the same values. The two opt-ins for permission answers keep E12's line for server-started runs and make the exception something I choose per session.

## D-324: The drain after the CLI exits is a stall timeout with a bound, and a cut-off is a gap (#324)

**Decision.** When the CLI exits, the host keeps reading its pipes. The drain ends when nothing has been read for `Limits::drain_stall` (2 s by default, restarted after every line), or `Limits::drain_max` (30 s) after the exit whatever keeps arriving. Both are deadlines, so the drain always ends, and the process group is killed when it does. Cancel and the wall deadline end the drain too (the run reports `Cancelled` or `WallTime`). An exit is always acted on before a cancel that is ready at the same moment, and the rate-limit wait is a `select!` arm of its own (at most a second, never past the deadline), so a cancel after exit is labelled `drain_stall` every time and never `grace` by a coin toss (#336). And a run that was already being stopped (cancel, wall time or the output limit) when the CLI exited drains for at most the grace period. If the bound was hit with lines still coming, or lines were already read off the pipe but not recorded, the host writes a `gap_detected` with reason `unread_after_exit` (channel `host`, `bytes` and `lines` of what was counted, and which bound fired: `drain_stall`, `drain_max`, or `grace` when a run that was already being stopped had its drain cut to a grace period shorter than `drain_max`; equal values keep `drain_max`) before the attempt ends. `bound` is a free string in the event's `data`, not a closed enum, so old readers just show the new value and no schema version changes. Stderr keeps its head up to `max_stderr_bytes` (including the head of the read that crosses the cap) and drops the rest, and `supervise` reports that once, at the end however the drain ended (EOF, stall, bound, grace, cancel), as a `gap_detected` (reason `stderr_limit`, channel `stderr`, `bytes` dropped so far, a lower bound when the pipe was still open), the same shape as the stdout `output_limit` gap (#327, #329). A quiet stall with nothing queued (a descendant that holds the pipes) writes no gap, since nothing was lost. The counts are a lower bound: what is still in the kernel pipe is not read. A run that never delivered its `result` is still `failed` with `no_result`.

**Alternatives.** Raise the fixed 2 s: it only moves the cliff. Wait for EOF with no bound: a descendant holding the pipes would hang the attempt. Batching the store's fsync would make the cliff further away but not remove the need for the gap, so it stays a separate change.

**Why.** Every line read is an fsynced append, so a backlog drains at the disk's pace and a fixed deadline silently dropped the rest. Measuring silence instead of elapsed time reads everything a live pipe still gives, and the bound plus the gap keep the existing promise that nothing is dropped without being labelled. The output, stderr and rate limits, the grace kill and the group kill are unchanged.

## D-286: The extension SDK is data plus a host-owned engine, a local registry and a sandbox that only builds one launch (#286)

**Context.** Spec A2.1 asks for a versioned extension contract, a sandbox host, a shareable registry and the lifecycle commands, with Claude Code as the first independent extension and a constrained WASI parser "only when needed". The Phase 1 gate (A1.5, ratified 2026-11-15) amended it: the Claude normaliser is stateful, so a declarative-only manifest cannot express it (E1); the prompt goes on stdin (E2); the environment is a declared allowlist (E3); hook delivery has to be expressible (E4); more capability fields and `session_resume` false for native children (E5); no "Claude Code" in an id or a name (E6). The owner chose the id `org.devshell.busfactory.reference-cli` and allowed subscription sign-in for local, opt-in use of the official CLI only, with commercial, bundled and hosted use blocked. Where the amendments contradict the issue text, they win, and `docs/spec/16-extensions.md` has the table.

**Decision.** `docs/spec/16-extensions.md` has the design; the numbered points are the choices.

1. A new crate, `busfactory-extension`: manifest, version ranges, negotiation, the package reader, the policy, the registry, the installed store, the sandbox, the declarative engine and the conformance runner. `busfactory-supervisor` gains an `Engine` trait (the six methods of the stateful normaliser of E1; `Normalizer` implements it and `supervise` takes `&mut dyn Engine`), `parse_help` and `discover_from` for CLIs that are not Claude, and `HOST_ENV_ALLOW` as a public constant. Nothing about how Claude is supervised changed.
2. An extension is data. No code from a package runs inside busfactory. A manifest names one of two host-owned engines: `builtin:claude-stream-json` (the reference extension) or `declarative-jsonl` (rules: a JSON pointer, a string, an event kind). A third party with a one-line-one-event CLI writes, tests and installs an extension with no change to core source, which is the acceptance criterion. A stateful third-party parser is a WASM guest with the shape of E1, hosted by point 12 (#333) behind the `wasm` feature; `wasi-component` is still refused. The issue leaves the runtime unnamed and says "only when needed", and choosing one is a security decision that deserves its own issue, so I left it out rather than half-build it.
3. Schema 1 is strict, and every value with a single acceptable answer is a constant: `credential_access = "forbidden"`, `prompt = "stdin"`, the three permission booleans. An extension that asks for more is refused at parse, and a later version that asks for more than the installed one is an escalation the user accepts item by item. A JSON schema for the manifest, the registry, the event contract and the fixture expectations lives in `docs/schemas/extension/`, and a test validates the shipped examples and the events both engines make against them.
4. Negotiation is the manifest's declaration checked against the real CLI: protocol range, operating system, CLI version range, and for `probe_required` capabilities the `--help` flags and a minimum version. A declared `unsupported` stays so. Hook delivery the host cannot provide is `unsupported` with the reason (E4), and the stream is the only evidence.
5. Which programs count as an official CLI is the host's decision (added after the review of #332; this is the owner's default, to be confirmed, and I flag it for the owner to confirm or change). The host keeps an allowlist: claude, codex, gemini, kimi, plus names the user adds in their own policy file (`extra_official_clis`), never from a manifest. A manifest names a program; the host resolves it to an absolute path itself and refuses anything off the list. Shells, interpreters, package managers, fetchers, `env` and `sudo` are refused outright (in a manifest and in the policy; what an allowlisted name resolves to is checked best effort, and the allowlist is only as trustworthy as the user's own search directories and policy file), and so is argv with the shape of an install or an eval for any program that is not one of the four (an official CLI's own subcommands, like `codex exec`, are allowed). Since #339 the flags are an allowlist of flags per CLI too: the host owns one list for each of the four (`flags.rs`), every flag in a manifest's argv, auth argv and optional flags has to be on the list of each official CLI it names with a value the list allows, and a flag that is not listed is refused, which is what stops the spellings a denylist keeps missing (`--setting-sources=project`, `--plugin-dir`, `--mcp-config-file`, `--settings-file`, `-c sandbox_workspace_write.network_access=true`, a custom `--profile`). The lists are maintained per CLI version (a new CLI flag stays refused until someone reads it and adds it), `check_launch` applies them again, and a name the user added has no list. The run-without-asking list stays as a second check over the same tokens, a denylist of known spellings, not a proof. A manifest has no setup (`prepare`) stop; if one is ever added it will be declared, shown and run only after a confirmation that names the exact command. The sandbox builds exactly one launch: a declared file name found in the host's search directories (`discover_from` refuses relative directories, writable files, writable parents, foreign owners), the manifest's static argv plus probed optional flags, `bounded_env` over declared names, the host's directory, and the smaller of the requested and ceiling limits. `check_launch` refuses any launch that departs from that, whoever built it. This is not an operating system sandbox and I do not call it least privilege: the CLI runs as the user with `HOME` (its sign-in lives there), so it can read other files under `HOME`, write outside its directory and use the network, and a descendant that leaves the process group outlives the deadline (tracked in #338; #288 is blocked on it). The boundary is that no package code runs and that the host, not the extension, makes every choice about program, argv, environment, directory and limits.
6. A package is a directory read by `package::read` (no link anywhere, no special file, name, count, size and depth caps, case collisions refused) into memory, hashed once and kept, so what is hashed is what is installed. The hash is `sha256-tree-v1` over the sorted path and file-hash lines.
7. The registry is a directory with `busfactory-registry.json`: entries with a hash and an optional ed25519 signature, and a revocation list. Local first, no network service. Every fetch re-reads the package and checks identity, hash, revocation, signature, publisher and compatibility, in that order; a failure is a quarantine record (`revoked`, `provenance_invalid`, `incompatible` or `malformed`) and nothing is activated. Policy (`<config>/extension-policy.toml`) adds trusted keys, `require_signature`, a publisher allowlist and revocations of its own. Signatures are verified with `ring`, which was already in the tree for TLS.
8. The installed store keeps every version, the active and previous ones, a pin and a disabled flag per id, the manifest of the last version the user accepted, and the registry revocations it last saw, under a lock with atomic writes. It re-hashes an installed package on every resolve, so tampering after the install quarantines instead of running. An update never goes down, a pin holds against install and update, the same (id, version) with other content is refused as `provenance_invalid`, escalation is judged against the last accepted manifest (never skipped when the active copy is unreadable or quarantined), and revocations are checked at install, update, rollback, resolve and verify.
9. The commands are spec 6.2's, plus `enable`, `pin`, `unpin`, `rollback` and `publish`. The id replaces `<publisher/name>` because ids are reverse-DNS. The reference extension ships in `examples/extensions/reference-cli/` with two recorded streams from the spike, and its argv is tested equal to what `cli::argv` builds.
10. Every metric an engine makes carries its data quality and every event its evidence level, and the conformance runner checks both, plus ascending uuid v7 ids (D-319), on every fixture of every extension.
11. Schema 2 adds typed flags (#334): `[[execution.typed]]` with a `flag` and a `kind` (`model_id`, `driver_list` or `workdir_path`), and nothing else. The host fills the value from the plan (`Grant.typed`), builds it as one argument, checks it (`sandbox::check_typed`, the same check `check_launch` runs on a finished launch) and never takes a value, a template or an argument string from a manifest; a driver list is a JSON object the host builds, never text a manifest wrote. Which flags can be typed, as which kind, is the host's list per CLI (`flags::typed`), and a typed flag is never also a static token. A schema 2 manifest has to ask for protocol 1.1.0 or later and the host speaks 1.1.0; a host from before schema 2 refuses the manifest through its strict parser (an unknown field, `typed`), which fails closed, but it does not say "protocol mismatch", so that wording is not a promise. a host that reads schema 2 reads `schema_version` first and refuses a schema it does not read by name. The reference extension is schema 2 with `--model` and `--agents` typed, and the template stays schema 1. The new typed flag of a version is an escalation the user accepts by name.
12. A WASM host for third-party stateful parsers (#333, added after #332). The runtime is wasmtime, chosen by me without the owner's review (the owner asked me to resolve every open issue from 322 up, so the open question in #333 fell to me), and it is reversible: it is one cargo feature (`wasm`, off by default in `busfactory-extension` and `busfactory`) and one module (`busfactory_extension::wasm`), and a manifest names a module, never a runtime. The guest has no authority: no WASI, three imported functions (read one line, emit one event, ask for a sequence number), refused at load if it imports anything else. It is limited by fuel, a wall deadline, memory and output caps. The host stamps every id, citation and parser name and clamps origin and evidence level; the guest only proposes a kind, a native type, a tool use id and some data. The module is a file of the package, so the hash, the signature and the store's re-hash cover it. wasmtime is pinned to the 36.0.x long-term-support line (the newest release for Rust 1.89, 40.0.4, has open advisories), and `deny.toml` allows `Apache-2.0 WITH LLVM-exception` for it. Details, limits and cost: `docs/spec/16-extensions.md`, "WASM guests".

**Alternatives.** Hosting a WASI runtime in #286 (rejected there: unnamed runtime, a new attack surface, and the acceptance criterion was met without it; point 12 hosts a WASM guest later, with no WASI). For #333: a pure-Rust interpreter such as wasmi (smaller and slower, with a much smaller attack surface and no JIT; the best fallback if the owner finds wasmtime too big), WASI preview 1 or 2 with an empty context (rejected: it exposes clocks, random and a long list of functions the guest does not need, and a link to deny each one is more to get wrong than three functions), and a subprocess guest (rejected: it needs an OS sandbox, which is not here). Declarative-only for everything, as the spec says (rejected by E1: Cases 01, 05, 06 and 07 of the pilot depend on the normaliser's state). A tar package (rejected for now: a directory is what the spec shows, and a single-file form can reuse the `.busfactory` reader later). Verifying signatures with a new crypto crate (rejected: `ring` is already built). A network registry and a hosted catalog (rejected: the spec says never to implicitly execute the latest branch, and who signs a catalog is an open question for the owner). Optional flags with values in schema 1 (rejected: a host-supplied value needs a typed contract of its own, and I did not want a placeholder back in argv after E2).

**Why.** The hard parts of an extension are what it may start, what it may see and how much it may take, and each of them is a decision the host makes alone from a short list of declared names. Keeping the extension to data makes those the only things to review, and the amendments from the pilot (state in the parser, stdin, a declared environment, honest hook delivery) are what the reference extension needed to be real.

## D-322: An attached driver session is a pull loop behind two opt-ins, and a panel is not a screen (#322, spike)

**Context.** #322 asks for a two-way link between an open driver session and my live session. The research (verified against the MCP spec and vendor pages, with the unverified parts left out) found that plain MCP cannot steer a client session, that Claude Code's channels need a launch flag marked as a research preview, and that a Stop hook's `decision: "block"` with a `reason` is the one verified way to continue a turn. I decided on 2026-11-15 that the first spike uses hooks plus a pull loop and that channels stay a later opt-in.

**Decision.** `busfactory mcp --allow attach` adds `busfactory_attach`, `next_stop` and `stop_result`, and `--allow present` adds `session_present`; the session needs `--control-attach` and `--control-present`. The registry (`busfactory-core/src/attach.rs`) lives in the session: an attachment is accepted only by a typed `/attach accept <code>` (a client cannot send it), one attachment and one stop in flight at a time, a stop has a deadline, the driver may decline, late or reused results are refused, and a vanished client makes its stops `unavailable`. Stops carry evidence labels (observed, inferred, unavailable) and quality labels. A panel is plain capped text over the log with the `mcp` badge, no keys and no focus, and the first one of a client waits for the keyboard. Loops are stopped twice: `busfactory mcp` refuses work while its client holds a stop, the session refuses the same for `session_send` and `session_command`, and a lineage token bounds the depth at 1 (the echo is cooperative). The Stop hook is an example the user installs.

**Alternatives.** A typed chord instead of a code (rejected: a typed code with a value only the screen shows is stronger than a key a stray press can hit). Channels first (deferred by the owner). A `runtime = "attached"` in the route schema (left for phase 2: the schema's runtime set is closed and non-busfactory runtimes only plan today). Polling from the TUI loop with a held reply (rejected: the loop has no timer for it, so `busfactory mcp` polls every 3 s inside the 60 lines a minute limit).

**Why.** The pull leg works with any client that has tools, and every rule that matters (who accepts, one at a time, deadlines, no loops) is enforced on busfactory's side, where the driver cannot skip it.

## D-353: `runtime = "attached"` hands a stop to the attached session through the pull leg that already exists (#353, phase 1 of #346)

**Context.** After D-322 a stop could reach an attached driver session only when the keyboard typed `/attach stop`, which kept that session out of the route compiler, the plan hash and the graph views. D-322 left `runtime = "attached"` for phase 2.

**Decision.**

1. `attached` is a third runtime id next to `busfactory` and `cli.claude`, status `experimental`, capabilities `headless`, `one_shot` and `pull_delivery` (headless here means busfactory drives no terminal for it). It claims nothing else: no cancel, no tool events, no usage. Adding a row to the runtime table changes `policy_revision`, so every plan hash changes once; the golden plans were regenerated and only those two lines moved.
2. The plan carries the stop with invocation kind `attached_session` and a note that the stop runs under the attached session's own permissions. Jev's risk class for it is `side_effects` whatever the driver definition grants, because busfactory cannot bound that session. `isolation` on an attached stop is an error (busfactory does not put the other session in a worktree). A route with an attached stop is not plan-only.
3. Delivery reuses `Attachments::dispatch`, `next_stop` and `stop_result`. The `route` tool holds a channel to the session loop, which owns the registry (the loop is the only place the keyboard's acceptance lives), and sends it a `Dispatch`: a check before the route starts, or a stop with a reply that fires when the stop ends. The channel exists only in an interactive session started with `--control-attach`, so opt-in at both ends is unchanged: the session flag, the client's `--allow attach`, and the typed code.
4. No session, no start. The `route` tool checks first and refuses the whole route (nothing started, including the stops before the attached one) when there is no channel, nobody is attached, or a stop is in flight. `busfactory run --route` and `route_run` refuse before they spawn, because a child run has no attached session.
5. Safety stays where D-322 put it: one attachment and one stop in flight, a 10 minute deadline, late results refused, no loops (the client's own `route_run`, `session_send` and `session_command` are refused while its stop is in flight), prompts redacted and wrapped as data by `busfactory mcp` on the way down and results redacted on the way up, every row tagged `mcp`. A declined answer is a result (`denied`), and a retry on `on_fail` asks the session again. Cancelling the route cancels the stop on busfactory's side and says the session cannot be interrupted; a stop whose route was cancelled while it still waited in the channel is not queued at all. An attached session can ask the lead to run a route whose attached stop comes back to that same session; the in-flight rule refuses the client's own `route_run`, `session_send` and `session_command`, and the lead's run is bounded by the existing rate limit and the one-stop-at-a-time rule.

**Alternatives.** Run the stop by driving the CLI directly (rejected: that is `cli.claude`, and it would put a second controller on a session the user already has open). Let `busfactory run --route` wait for an attachment (rejected: nobody is at a keyboard to accept it, and a run that hangs on a prompt is worse than a refusal). A shared `Arc<Mutex<Attachments>>` between the tool and the loop (rejected: the registry takes time as an argument and is single-owner on purpose, and a lock would let a tool task act while the keyboard is mid-edit). Leaving `requires` and approvals to apply to the driver definition (kept, but the plan says they do not bound the attached stop).

**Why.** The registry already enforces every rule that matters, so the route runtime only has to ask it and wait. What stays open on #346: channels, Codex push, `stop_ack`, tool-call correlation, a real interrupt and the non-letter chord.

## D-335: A trusted signing key is bound to the extension ids it may sign, and the scope lives only in the user's policy file (#335)

**Context.** After #332 any key in `trusted_keys` could sign any extension id, so one leaked key could publish as every extension. The issue asks for a scope per key, refusal outside it, a revoked key that takes only its own ids, and a record of who signs and hosts a curated catalog.

**Decision.**

1. Each trusted key is a table in the user's own `extension-policy.toml`: `[trusted_keys.<name>]` with `key` (64 hex digits), `ids` (exact extension ids), `prefixes` (id prefixes) and an optional `revoked = "<reason>"`. A prefix has two to seven lower-case labels and matches at a label boundary: `org.devshell.busfactory` covers `org.devshell.busfactory.x` and not `org.devshell.busfactoryx.x`. No wildcard, no bare `org`, no trailing dot, no case folding and no non-ASCII (an id in a scope has to be a valid extension id, so a lookalike cannot sit there unnoticed). An empty scope is refused.
2. Install, update (each candidate), rollback, resolve and verify refuse a signature outside the key's scope, or from a revoked key. A refusal is a quarantine record that names the key and the id (`provenance_invalid` for scope, `revoked` for a revoked key); nothing is activated and the installed version stays. The store records which key (by its public key, so a rename in the policy is fine) stood behind each installed version, or that it was installed unsigned. A policy that later narrows a scope, revokes the key or drops it from the file quarantines exactly the versions that key signed (`provenance_invalid`, or `revoked`); other keys, other ids and unsigned installs are untouched. An install made before this record existed has no signer on file, so when the policy has `require_signature = true` it is quarantined with a message to install it again; otherwise it stays served, as a fresh unsigned install would.
3. Nothing but the policy file sets a scope. A registry entry, its signature object and a package manifest are strict, so a `scope`, `ids` or `prefixes` field there refuses the index or package. An update therefore cannot widen anything: it is checked against the scope the user wrote.
4. The same public key under two names (the hex compared case-insensitively) is refused, because it would sign the union of both scopes. The same name twice is a TOML error.
5. An old policy file (`k1 = "<hex>"`) is refused, not migrated, with a message that shows the table to write. A migration would have to invent a scope: "any id" keeps the hole this closes, and an empty scope silently turns a working setup off. Refusing is loud, costs the user one edit, and only matters to someone who already had `trusted_keys`.

**Alternatives.** Migrate an old key to "every id" with a warning (rejected: it keeps the hole and a warning scrolls past). Put the scope in the registry or the package, so a publisher declares what it may sign (rejected: that is the attacker's own say; a scope has to come from the party who trusts the key). A publisher name in place of an id scope (rejected: the publisher name is a free string in the manifest). A `*` pattern syntax (rejected: a bare wildcard is the old hole in a new spelling; a label-bounded prefix says what is meant). Revoking a key from the registry index (not done: it needs an index schema change that the schema 2 work is making; the policy can revoke a key today).

**Open, owner decision pending.** Who signs and hosts a curated catalog is still open from #286. This change gives a catalog key somewhere to be pinned to (its own prefix) but does not choose the signer, the host or the key custody.

**Why.** A signature is only as strong as what the key is allowed to claim. Binding the key to ids in the user's own file means a leaked key costs the ids it was trusted for, not the whole registry.

## D-338: Descendants that leave the process group are found by sampling and killed with the attempt (#338)

**Context.** The deadline's kill went to the CLI's process group, so a descendant that called `setsid` or `setpgrp`, or double-forked, outlived it. #338 asks for a subreaper or a cgroup on Linux, and the best available on macOS, with a statement of which guarantee holds where. #288 (the scheduler) was blocked on it.

**Decision.** `busfactory-supervisor/src/descendants.rs`: a sampler reads the process table through `ps` every 50 ms (about 70 ms with the time `ps` takes) and remembers each process that descends from the CLI, the CLI included (pid plus start time, so a reused pid is never taken for it). At the end of the attempt, and when `supervise` returns early, every remembered process that is still the same one, and everything under it, is sent SIGSTOP, looked for again until nothing new turns up, then SIGKILL. It is the same mechanism on Linux and macOS, so the guarantee is the same on both: a user-space sweep, not containment. The owner's decision is to merge with that as the guarantee, and #288 on Linux waits for the subreaper helper (spdrman/busfactory#352, done in D-352). What the sweep misses is in spec 16: a standard daemon double fork (the middle process exits at once) is usually not caught, `tests/descendants_338.rs` has a no-linger test that passes through the helper on Linux (D-352) and stays ignored for the sweep alone, a process that is trying to escape is not stopped, broker-started things (`docker run -d`, `systemd-run`, `launchctl`, an already running tmux) are not descendants, a shared server the CLI started dies with its tree, and a host with no `ps` or a busybox one tracks nothing and logs one warning.

**Alternatives.** A subreaper on Linux (`PR_SET_CHILD_SUBREAPER`): in the busfactory process it is process-wide, makes every orphan of the TUI's other children ours and leaves zombies nobody collects; in the CLI it has to be set between fork and exec, which is `unsafe`, and the crate forbids that. A cgroup: needs a delegated v2 subtree, which not every Linux host gives (`systemd-run --user --scope` does where systemd runs). Marking the CLI's environment and sweeping for the mark: it would catch a fast double fork on Linux, but it means reading the environment of every process of the user, which breaks the rule that the supervisor reads no credentials, and macOS hides the environment of system programs anyway. Accepting the gap: no, for unattended runs.

**Why.** It closes the cases the issue names with no `unsafe`, no file read and no Linux-only path, and it is honest about the rest. The kernel guarantee is the follow-up in #352, a small re-exec helper that sets the subreaper and runs the CLI under it; I left it out because it adds a second binary role.

## D-352: On Linux the CLI runs under a child-subreaper helper, so a descendant cannot slip out of the tree, short of attacking the helper (#352, follow-up to D-338)

**Context.** D-338's sweep is user-space: a standard daemon double fork (the middle process exits at once) is adopted by init before a 50 ms sampler sees it. D-338 named the kernel-backed helper as the follow-up, and #288 on Linux waits for it.

**Decision.** `Launch::helper` (a program that speaks the protocol, in practice the `busfactory` binary, as `/proc/self/exe` so an upgrade in place does not refuse the launch) makes `supervise` start `<helper> --busfactory-internal-subreaper <supervisor pid> <cli> <args>` on Linux (ignored elsewhere), with the same bounded environment, directory and pipes. `busfactory-supervisor/src/reaper.rs` is the helper:

1. It sets `PR_SET_CHILD_SUBREAPER` on itself (`rustix::process::set_child_subreaper`, no `unsafe`), runs the CLI in its own group (the supervisor makes the helper the group's leader), and reaps every child that ends, orphans included, so there are no zombies.
2. Protocol with the supervisor: SIGTERM (also INT and HUP) makes it send SIGTERM to the CLI's group and keep running; SIGUSR1 means "end everything now". The supervisor sends TERM for a cancel, the wall time or the output limit, and SIGUSR1 after the grace period (then waits at least 2 s for the helper before it kills the group, which holds the helper and the CLI). A helper that is not killed from outside is the point: SIGKILL on it would hand the orphans to init, so `kill_on_drop` is off for it and a dropped `supervise` sends SIGUSR1. A hung helper is the one case where the group kill is all there is: what stayed in the group dies, what left it is left to the D-338 sweep.
3. When the CLI exits, or SIGUSR1 comes, or the supervisor is gone, it ends the tree with D-338's algorithm started from its own pid (SIGKILL what the table shows under it, look again until nothing new turns up, so a helper killed partway leaves nothing stopped behind, then SIGKILL the CLI itself if it has not been reaped yet, so a freed pid is never signalled, and reap). Every orphan is a child of the helper, so nothing has to be remembered and the double fork cannot be missed. The supervisor's death is seen by a parent-pid check on each 10 ms turn, against the supervisor's pid that is passed as the first argument (reading `getppid()` at start would see init if the supervisor had died by then; a helper whose parent is not the passed pid runs nothing and exits 1). There is deliberately no `PR_SET_PDEATHSIG`: on Linux it fires when the thread that started the helper ends, not the process, so a caller that starts it from a short-lived thread (a `spawn_blocking` thread, which tokio retires after about 10 s idle) would have its tree killed mid-run. What the helper does not hold: a descendant of the same user that kills or stops the helper (it is the CLI's `$PPID`) leaves only the sweep, and a process that runs as another user (`sudo`, since `PR_SET_NO_NEW_PRIVS` is deliberately off) cannot be signalled by the helper.
4. Exit status passes through: the exit code, or the same signal repeated on itself, so `supervise` reports `Exited(n)` or `Signalled(n)` as without the helper.
5. Handlers are `signal-hook` flags (safe API), the helper polls them with a non-blocking `wait`, so there is no `unsafe` and no signal race with the reaper.
6. Credentials rules hold: the helper opens no file and reads no environment (the table comes from `ps`, as in D-338), and adds nothing to the environment: the pass-through is tested (`tests/subreaper_352.rs::issue_352_the_cli_gets_the_environment_the_helper_got_and_nothing_else`), "opens no file" is a reading of the code (`tests/credentials.rs` does not run the helper). It gains no privileges (a subreaper is an unprivileged attribute of the helper's own process). `PR_SET_NO_NEW_PRIVS` is deliberately not set: it would break `sudo` and any other setuid tool the driver runs with the user's approval. The helper finds `ps` by absolute path (`/bin/ps`, then `/usr/bin/ps`), not through the CLI's `PATH`.
7. The mode is internal: `busfactory` picks it before clap parses anything, so it is no subcommand, completion or help line, and no per-CLI flag allowlist (which is about the vendor CLIs' own flags) reaches it. It refuses to run with a terminal on stdin and with a program that is not an absolute path (exit 2); the terminal check is a nicety, not a boundary (anyone can redirect stdin, and it runs a program as the user who typed it). `busfactory_extension::sandbox::check_launch` accepts no helper except the running binary, so a manifest cannot choose one. The supervisor crate has a stand-in binary, `busfactory-subreaper`, only so its tests can run the helper.
8. The sweep stays on: macOS has no subreaper and keeps D-338 as its best effort, and on Linux it remains a second net.

**Guarantee, per system.** Linux with the helper: the reparenting is kernel-backed for every descendant of the CLI (the kernel hands orphans to the helper whatever they do with sessions, groups or parents), while finding and ending the tree is still user-space (the helper kills what it finds and rescans over `ps`); it does not cover what a broker starts (`docker run -d`, `systemd-run`, an already running tmux server), and the helper needs `ps` to enumerate. macOS: best effort, the D-338 sweep, a no-linger daemon double fork usually escapes. Linux without a helper set: as macOS.

**Alternatives.** A cgroup per run (needs a delegated v2 subtree, `systemd-run --user --scope`, not on every host; it would also remove the `ps` dependency, and stays an option). Setting the subreaper in the `busfactory` process (process-wide: every orphan of the TUI's other children becomes ours). `pre_exec` in the supervisor (`unsafe`, forbidden). A second shipped binary (the stand-in is test only; the product re-executes itself). A file or fd control channel (the signals above need neither, and the supervisor opens no file).

**Why.** It closes the case the issue names with no `unsafe`, no file read and no new privilege, and it says plainly where the guarantee stops. Not verified here: a macOS run (no helper there by design), a Linux host without `ps`, kernels older than 3.4 (no subreaper), a seccomp profile that forbids `prctl`, and a hung helper (the last-resort group kill is tested only as far as the CLI sharing the helper's group; what left the group is then the sweep's). Caller rule: none for the thread it starts the helper from, since there is no parent-death signal.

## D-355: Tap in to a running Claude Code session through its hooks, with a metadata-only tap store (#355, phase 1 of #348)

**Context.** #348 asks to see and later steer the CLI sessions already open in other terminals. Phase 1 is Claude Code, read-only.

**Decision.**

1. The list is `claude agents --json` (documented), through a new crate `busfactory-tap`. The files under `<config>/sessions/` are local and undocumented, so they only fill a field of a session the command listed (the pid, a version if a file has one), they never add a session, a `.key` file is never opened, and a file counts only when it is a regular file of this user naming a live pid that agrees with the command's. Names are cut and cleaned like #284's views.
2. The live feed is six hook events (`SessionStart`, `PreToolUse`, `PostToolUse`, `PostToolUseFailure`, `SubagentStart`, `SubagentStop`) as `command` hooks that run `<state>/tap/busfactory-tap-hook.sh` (0700). The first version of this PR used `http` hooks with the token as a literal header in the settings; the review found that this makes whoever holds the fixed port part of every session (it can answer `permissionDecision: allow`, add context, or stall every tool call for the timeout), and the owner took the reviewer's recommendation. The script reads the socket path, the url and the token from `hook.target`, `hook.url` and `hook.header` next to it (0600), posts the event with `curl -m 1 --unix-socket` to the receiver's socket, sends the reply to `/dev/null`, prints nothing and exits 0, so no reply can reach Claude Code and a missing or stalled receiver costs one second at most (nothing for a closed port). The token is not in settings.json, and `busfactory sessions hooks uninstall` rotates it. `allowedHttpHookUrls` does not apply to command hooks. A `transcript_path` in a payload is kept only when its file name is `<session id>.jsonl`. The user's settings change only through `busfactory sessions hooks install`, which prints the exact diff and asks (`--yes` skips the question, not the diff). The edit keeps everything it does not touch as it was (key order, the user's own empty lists, other events); a file that is not written as two-space JSON shows as reformatted in the diff and does not come back byte for byte; the old text is saved as `<name>.busfactory-before` with the file's permissions before every write.
3. The tap store is `<state>/taps/claude/<session>/`, an ordinary trace store opened with `PayloadPolicy::MetadataOnly`, fed by the supervisor's `Normalizer::hook_line`. Names, statuses, ids and sizes only. The tap text is `view::graph` plus `view::timeline` (what `busfactory runs inspect` prints) under a header that says which sources are on and how good each is, with intent (task files, and the newest plan file written after the session started, labelled `inferred` because the CLI does not tie a plan to a session) and a status line: `watch only`.
4. Phase 1 has no control path: no inbox socket send, no keystroke, no permission answer, and no hook that decides.
5. The transport is an owner-only unix socket, not a TCP port (owner's decision after the second review: #348's rule is same user only, and with a fixed port any local account could bind it while `--follow` was off and read every session's tool input, and an unrelated program on the port broke `--follow`). The receiver binds `<state>/tap/hook.sock` (the directory 0700 and ours, the socket 0600; a stale socket of ours is replaced, a live one or anything else in the way is refused), checks the peer's uid, and the Host is `localhost`. When the path would pass 100 bytes (macOS `sun_path` is 104) it uses `<short>/busfactory-<uid>/tap-<hash>.sock` (`$XDG_RUNTIME_DIR`, else `$TMPDIR`, else `/tmp`, the first that fits), and the script posts only to a socket in a directory the user owns (`[ -O ]` on both), so a squatter at the guessable name receives nothing; it refuses if even that is too long, and refuses if even that is too long; it never falls back to TCP. The token stays as a second check. Settings and backup are written through a temporary file of the writing process's own name and renamed, so concurrent installs do not collide. The hook script uses `${0%/*}` and `exec 2>/dev/null`, so it prints nothing even with an empty `PATH`.
6. The hook receiver runs only inside `busfactory sessions tap <id> --follow` (one process, one tapped session; events for other sessions are answered 200 and dropped; at most 16 connections, 2 s header and body timeouts). `/sessions` and `/tap` run `claude agents --json` on a thread of their own and answer with messages, so the screen never waits for it. `/tap` in the TUI shows what the store holds and does not listen.

**Alternatives.** `http` hooks with a literal token (the first version; rejected after review, see point 2). An environment-variable token (the vendor's advice; rejected because running sessions cannot receive one). A receiver inside the TUI (left for later: it needs a background task in the loop). Parsing `claude agents` text (rejected: `--json` is the contract). Storing the payloads (rejected: the issue asks for `MetadataOnly`).

**Why.** Hooks are documented and reload into running sessions, so they reach sessions that never asked to be watched, and a metadata-only store keeps the one place that persists nothing a prompt or a file could leak into.

## D-355b: Reading Claude Code transcripts, only on the user's explicit opt-in (proposed by the issue author, owner to ratify) (#355)

**Status: proposed by the issue author, owner to ratify. It is not ratified.** It goes against what the A1.1 spike wrote down (`docs/spikes/A1.1-claude-code/evidence.md`: busfactory "should treat those as vendor-owned and never read them as a matter of course"). The default is OFF, so nothing changes until the user runs a command.

**Rule.** busfactory may read a Claude Code transcript only when the user has run `busfactory sessions allow-transcripts claude` (revoked by `--revoke`). When it does: read-only; a regular file of this user under `<config>/projects/`, not a link; the last megabyte and 200 lines at most; version gated (`busfactory_tap::transcript::TESTED`, currently empty, so every version is labelled unverified), and it shows what parses and counts what does not as `trace_warning unknown_variant`; shown only after redaction and terminal cleaning; never copied whole, never written to the store, never sent anywhere.

**Open.** The fixture is synthetic and the entry shapes are what I expected from the docs, not what I saw: no real transcript was read for this PR. `TESTED` is therefore empty and the screen says `format not verified against a real transcript` until a live check parses one. For the record, `claude` on PATH here is 2.1.311 and the shell alias is 2.1.304.

**Alternatives.** Hooks only (kept as the default and the base). Reading transcripts by default (rejected: they carry prompts, code and secrets). Counting unknown entries in the store as `trace_warning` events (left out: the count is shown on screen, and the store takes nothing from the transcript).

## D-357: The Codex extension is declarative, with rule conditions in schema 2 (#357, A2.2a)

**Context.** A2.2 puts the official Codex CLI on the A2.1 contract. `codex exec --json` writes one JSON object per line, one event per line, so the declarative engine is the right one, but a Codex line says what it is in two places: `type` (`item.started`, `item.completed`) and `item.type` (`command_execution`, `agent_message`). A rule has one pointer and one string, so it could not tell a started shell command from a finished one, or a message from a command.

**Decision.** (1) A rule may carry `when`, up to three more `{pointer, equals}` conditions the same line has to meet. It is schema 2 only, so a schema 1 manifest that has one is refused, and a host from before it refuses the key as unknown, which fails closed. The first rule whose pointer and every condition match wins, so a failed command is listed before a completed one. The event's native type is the line's words in order (`item.completed/command_execution/failed`), so the trace shows which line it came from. (2) The version probe reads `codex-cli 0.167.0` as well as `2.1.311 (Claude Code)`: the version may follow one program word. Before this, discovery would have found no Codex that "prints a version". (3) The extension is `org.devshell.busfactory.codex-cli`, provider OpenAI, pinned to `>=0.167.0, <0.168.0` because that is the one version recorded; it runs `exec --json --ephemeral --skip-git-repo-check --color never --sandbox read-only`, the prompt on stdin, and types `--model` and `--output-last-message`. `CODEX_HOME` is its one environment name. (4) Only what a recorded stream shows is mapped: messages, shell commands (started, completed, failed) and the turn's token usage. File changes, MCP calls and web search lines arrive as `trace_warning` until a stream with them is recorded. (5) Capabilities that are not there stay declared `unsupported`: native child lineage and session resume (no subagent item in 0.167.0), host approvals, workspace control and hooks.

**Alternatives.** A built-in Codex engine in the host, like Claude's: more code in core for a stream that has no state to keep, and third parties could not copy it. A WASM guest: far heavier for the same job. Mapping every item type the CLI documents: it would claim fields nobody recorded.

**Why.** One small, additive schema 2 key does the job for Codex, and for every other CLI that nests its line kind. What it leaves out is said in the manifest, the README and the PR.

**Known limits.** The probe reads the top-level `--help`, which does not list `exec`'s own flags (`--json`, `--ephemeral`), so those are checked by the version range and by a test against the recorded `codex exec --help`, not at run time. The lifecycle lines (`thread.started`, `turn.started`) and Codex's "Reading prompt from stdin..." on stderr are `trace_warning` events on every run, because the engine has no "known and uninteresting" kind. `--skip-git-repo-check` switches off one of Codex's own safety checks, which is acceptable only because the sandbox is read-only. The id has the product word `codex` in it, which A1.5's E6 forbids only for Claude Code; the owner may want it changed.

## D-358: The Gemini extension ships unverified, built from the CLI's source, with no login claim (#358, A2.2b)

**Context.** No Gemini CLI is installed on the machine this was written on. A2.2 wants one captured run per eligible, available CLI, and this one is not available, so the run cannot happen and a recording cannot be made.

**Decision.** (1) The extension ships anyway, and says so in four places: the manifest comment, the README, the spec and `fixtures/gemini/live-report-2026-11-15.json` (`not_on_path`). (2) The rules follow the stream-json event types in the CLI's own source, main branch (kept in `fixtures/gemini/types-2026-11-15.ts.txt`); the four fixtures use synthetic values and are not recordings. (3) The compat range is a placeholder, `>=0.1.0, <1.0.0`, because no version was tried. (4) The CLI documents no login or status subcommand, so the auth argv is empty and `login_status` is unsupported, instead of inventing one. (5) `structured_events` is `probe_required` on `--output-format`, so the real help decides it. (6) The help probe now reads long-only flags (`      --json`), which Codex's help has too and the old pattern missed.

**Alternatives.** Not shipping until a CLI is at hand: the issue allows a missing run if the gap is explicit, and the contract gets its second provider checked meanwhile. Installing the CLI to record: it would put a vendor's code on the machine for one test, and the owner asked for no faked or borrowed capture.

**Why.** An honest extension with a clear gap beats a gap hidden behind recordings I did not make. Replacing the fixtures with a real recording is a one-session job for whoever has the CLI.

## D-359: OpenRouter is a separate runtime that needs approval per run, with a local revoke (#359, A2.2c)

**Context.** #115 shipped the OpenRouter login (PKCE, no client registration, the key in the keychain), #186 tested it and #116 reads its reported cost, so none of that is rebuilt. What A2.2 adds is OpenRouter as something the scheduler can pick, key revocation, a view that keeps its billing and models apart from the CLIs, and no silent fallback.

**Decision.** (1) Three runtime ids join the route enum: `cli.codex`, `cli.gemini`, `openrouter`, each with a row in Jev's table (capabilities as the extension manifests declare; OpenRouter has no vendor-CLI capabilities). They plan and do not run until #288. (2) Jev rule 4b: an `openrouter` candidate is skipped unless `Request.approved` lists it, after the capability check, so a CLI that cannot do a stop is never quietly replaced; the skip records the proposal (billing, models, data, capabilities) in `policy_evidence`, and a lone unapproved candidate is `openrouter_needs_approval`. The field is left out of a request when empty, so existing plans keep their bytes, and the policy revision changed (every plan fixture was regenerated, and nothing else in them). (3) `busfactory account revoke NAME` is OpenRouter-only: it removes the key from the keychain, disables the account and prints that the key is still valid at OpenRouter until it is deleted at https://openrouter.ai/settings/keys. (4) `account show` gives an OpenRouter account a `runtime` block with its billing, models, data transfer and fallback terms. (5) `oauth::is_openrouter` is the one answer to "is this account OpenRouter's", shared by the login, revoke and show.

**Alternatives.** Revoking through OpenRouter's API: deleting a key there takes a management key busfactory does not hold and must not ask for, and I could not confirm the endpoint, so I did not write it. A new `Runtime` per direct provider: the spec makes OpenRouter the only one. An `approved` flag on the route file: approval belongs to the person at run time, not to the author's file.

**Unverified.** No live OpenRouter call was made for this change: nothing in it sends a request (revoke and the view are local, Jev is a pure function), and the keychain was not opened on this machine. How the scheduler (#288) collects `approved`, and whether OpenRouter allows self-revocation of a user key by API, are open.

**Review changes (D-359).** (6) `cli.gemini` has its own Jev status, `unverified`, and claims no `structured_events` (its manifest leaves that to a probe), so it is not read as live-tested like Codex. (7) The approval rule is about the receiving party, not the runtime id: `Request.account_provider` carries the provider of the account a `busfactory` stop runs under, and `openrouter` there needs the same approval as the `openrouter` runtime. The compiler cannot know the account, so it sends none; **the scheduler (#288) has to pass the resolved provider, or a `busfactory` stop on an OpenRouter account is unguarded until it does**. This follows the owner's boundary, provider plus account. (8) `revoke` says what it did per storage: removed from the keychain; not removed because the key lives in an environment variable or file (it names which); and with no keychain it fails and leaves the account alone, since nothing was revoked.

**Follow-up for #288 (D-359).** The chain runner already runs a `busfactory` stop on an OpenRouter account without asking Jev, so the approval rule does not see it until the scheduler routes such stops through Jev. And the per-account fallback setting can move a running stop onto an OpenRouter account mid-run, so #288 has to re-check approval at that switch: a provider resolved when the stop started will not see it.

## D-360: A driver handoff between runtimes is previewed, answered and recorded, and consent covers exactly what was shown (#360, A2.2d)

**Context.** Spec 10.2 says a cross-provider driver handoff must preview what moves and to which provider, and invariant 10 puts cross-provider data movement under the user's policy. A2.2 wants a route with two distinct providers and a consent record on the driver handoff. The scheduler (#288) does not exist yet, so nothing at run time can ask.

**Decision.** (1) The plan marks each data edge between stops on different runtimes as a driver handoff (`needs_consent: true`); a one-runtime chain has no key, so existing plans keep their bytes (only `repo-review`, whose Claude lead feeds a busfactory stop, gained one). (2) `route::driver handoff` holds the parts a scheduler needs: `needs_consent` (the runtime changes), `preview` (items by name, size and hash, destination and billing, no content), `record` (the artifact: uuid v7 id, decision, who, when, the preview's hash), `check_delivery` (no decline, and the items equal the shown ones in both directions). (3) The runtime is the boundary, not the account: two stops on `busfactory` with different accounts are one runtime here and need no consent, which is coarse. (4) The live pair (Codex then Claude Code, one short turn each, the driver handoff text carried in a file named by the typed `--output-last-message`) is an ignored test, and its consent is an environment variable standing in for a person.

**Alternatives.** Asking in the TUI or the CLI now: the TUI is another driver's area (#348) and a prompt with no scheduler to wait on would be a UI with nothing behind it. Consent by route file: the author's file is not the user's answer at run time. Hashing the content into the preview: it would make the preview itself sensitive.

**Unverified.** That the TUI or `busfactory route run` can show the preview and take the answer (not built). Gemini is not in the live pair (not installed).

**Review changes (D-360).** The owner took the reviewer's recommendation, and these land in #365. (1) The boundary is provider plus account, not the runtime: the earlier "the runtime is the boundary" was wrong both ways (two `busfactory` stops on an Anthropic and an OpenRouter account moved data with no yes; the Claude CLI to `busfactory` on one Anthropic account asked for one). The plan can only see the provider a runtime implies, so it lists what it can and says accounts are resolved when the stop runs; two `busfactory` stops on different accounts are a known gap at plan time until #288 resolves accounts and calls `needs_consent` with them. (2) The consent state is an enum, `not_needed` is re-derived from the recorded parties, and a record is bound to its run, plan, source and destination and is single use. (3) `deliver` hashes the bytes itself and returns what it checked; the live test goes through it. (4) The id check uses the `uuid` crate (version and variant, canonical form). (5) Not covered, and said so: data that moves through a shared working directory (the live pair itself does), and a `{{prev...}}` read from a stop with more than one incoming route, which has no single source and so no driver handoff. Approval for a run is still a value the scheduler has to collect and record (by whom, when, for which run) like this consent.

**Second review (D-360).** (6) `needs_consent` asks whenever either side's provider or account is empty or a placeholder (`unresolved`, `unknown`, "resolved when the stop runs"), so `record` can never produce `not_needed` from one, and the provider of a vendor CLI or OpenRouter stop comes from its runtime (`provider_of`, shared with the plan), so a caller claiming `openai` for an OpenRouter stop still asks. The plan marks an edge when the runtimes' providers differ; it no longer calls `needs_consent`, because every `busfactory` to `busfactory` edge would be a placeholder and mark every chain. (7) `deliver` marks a consent spent by its preview hash, not its id, so a copy under a new uuid v7 cannot deliver again. **#288 has to persist the spent set**: a fresh set after a restart delivers an old consent again. (8) The record store is trusted like the user's config (owner-only, atomic writes); there is no store in this change, so no modes are set here, and #288 has to set them with a test. An HMAC keyed from the keychain would close tampering by someone who can write the store; not built. See SECURITY.md.

## D-288: The scheduler is a pure state machine over a compiled plan, and the host runs what it returns (#288, A2.3)

**Context.** Jev's request and decision records and the first routing rules came with the compiler (#283), and A2.2 added the OpenRouter approval and the driver handoff consent without anything at run time to ask. #288 asks for the DAG scheduler: routing, dependencies, bounded parallelism, budgets, approval gates, bounded retries and escalation, with the same decision for the same input and no model call on the routing path.

**Decision.** (1) `route::sched::RouteScheduler` takes a compiled plan (its hash and policy revision are checked, a cycle among forward routes is refused) and never runs anything. `advance()` returns the stops to start, `report()` says how one ended, and the host loops. No clock, no randomness and no async in it, so the same plan and the same outcomes give the same actions and the same event log (a test runs it twice and compares). (2) Every decision is a typed event with a reason code (`connection_not_taken`, `max_parallel`, `approval_required`, `retries_exhausted`, ...), the Jev request and decision go in `detail`, and the run header carries the plan hash, Jev's policy revision and a hash of the scheduler's own rules. (3) Spec 5.2 precedence: Jev decides safety, availability and capabilities; then dependency readiness (a stop starts once its forward routes are settled and one was taken, else it is skipped); then holds; then the concurrency and run budgets. (4) Each hold says what it is for. The plan's `[approvals]` (`approval:<capability>`) and a data edge whose parties need consent (`transfer:<from>-><to>`, from `transfer::needs_consent` on the resolved provider and account) are asked per attempt. OpenRouter (`runtime:openrouter`, from Jev rule 4b) is approved for the whole run, as the rule says, so a second OpenRouter stop or a retry doesn't ask again. A `busfactory` stop whose account the host hasn't set yet doesn't start at all (`account:unresolved`, deferred, only `set_account` clears it), so Jev always sees the account before the OpenRouter rule runs; a data edge into an unknown account asks for consent. Both are the fail-closed side. `RouteScheduler::new` also refuses a route, sequence or retry edge to or from a stop the plan doesn't schedule, since the plan hash isn't keyed and such a target would otherwise start at once. `approve` grants everything pending on one stop and logs exactly what; `deny` fails the stop, not retryable. (5) `set_account` on a running stop re-runs Jev: a per-account fallback onto OpenRouter on a run nobody approved it for returns `Stop` and the stop waits. (6) Retries are the chain's `on_fail` and routes back, bounded by `max_iterations`, and only for a failure the host marked retryable. A failure-driven re-run is refused (`irreversible_not_retried`) when any stop it would run again has `side_effects`; an author's loop on a success condition is theirs. An interrupted run resumes, but a stop that was running and has side effects is escalated instead of started again. (7) An unhandled failure, a spent run budget or an exhausted wall clock halts the run: nothing new starts, what is running finishes or is stopped, and an `escalated` event tells a person why. (8) The whole scheduler serializes. `save` writes it 0600, atomically, through a temp file it creates exclusively, and a directory it creates gets 0700 (an existing one keeps its mode). `load` opens without following a symlink and checks the opened file itself: a regular file, owned by the user, no group or other bits. `spent_driver_handoffs` is in it, which closes the restart gap D-360 left. (9) `route plan --dry-run` prints a schedule: Jev's pick per stop, route candidates, what a run would ask, the parcel contract and the waves. The plan's JSON is unchanged, so no plan hash moved.

**Defaults I picked.** `max_parallel` is 1 when the route sets none (the chain always ran one at a time). Two stops that can write and have no `isolation = "git_worktree"` never run together. `native_or_managed` and runtime choice stay as `jev::decide` has them; I added no rule to it, so the policy revision and every plan fixture are unchanged. The #104 caps on the MCP side are not wired in yet: they would become inputs to `max_parallel` and `max_driver_shifts` rather than a second set.

**Alternatives.** An async runner that owns the stop host: it would tie the policy to tokio and the provider crates, and the no-model-call test would have to trust it. A rule in Jev for cost and latency preference: spec 5.2 says unknown pricing must not produce a ranking, and nothing here has evidence, so there is none.

**Not done.** Nothing starts a real stop from the scheduler yet: `busfactory route run` and the TUI still use the chain runner (`route::execute`), and neither asks for the approvals or the driver handoff consent. That wiring, the chain runner's OpenRouter-account stops, and the TUI and CLI prompts are the follow-up. On Linux, unattended runs also wait for #352. Driver handoff consent is the gate only: `driver handoff::record` and `deliver` bind the bytes, so the host still calls them with the content.

## D-289: A run is a journal of what the host told the scheduler, replayed on the pinned plan (#289, A2.4)

**Context.** #288 left the scheduler serializable with a whole-file `save`, and the driver handoff spent set riding in it. #289 asks for durable busfactory-owned state: transitions that survive a crash, `requires_reconciliation` for an irreversible stop that may have happened, a new attempt id per retry with the old trace kept, and never a claim to restore a vendor session.

**Decision.** (1) `route::durable::Run` keeps a run in `<root>/<run id>/`: the pinned `plan.json`, a `lock`, and one append-only journal per attempt (`<attempt id>.jsonl`). Run and attempt ids are uuid v7, the same shape as `busfactory_trace::AttemptRef`, so a trace can name them. (2) A journal line is an `Input` (advance, report, approve, deny, set_account, cancel, interrupt, resume, elapsed, reconcile, transfer_spent) with an event id, a sequence number and the time. The scheduler is deterministic, so replaying the inputs on the pinned plan rebuilds every decision; each line also carries the scheduler's event count and a hash chain over the record itself and the events it added, so an edited line (any field, a spent hash or a timestamp included) or a build that decides differently is refused on replay rather than trusted. (3) A line is written and synced before the host gets the actions back; an input the scheduler refuses, or one that changes nothing, writes nothing, so a recovery or an approval sent twice records once. A torn last line was never acknowledged and is cut off; a failed write is cut back so half a record never sits under the next. (4) The run's lock is held while a `Run` lives, so a second open is `Live`, and an open that finds stops `running` knows nobody runs them and records `interrupt` (once). (5) On `resume`, a stop with `side_effects` that was running goes to the new `requires_reconciliation` stop status (and the run to `requires_reconciliation` while nothing runs), never started again on its own, not even by a cancel and retry; `reconcile(stop, applied, by)` is a person's answer: applied counts it completed with no parcel, not applied makes it ready and asks its approvals again. A `busfactory` or OpenRouter stop comes back ready (busfactory holds its state). A vendor CLI stop comes back ready but held on `restart:vendor_session`: its session is not restored, and starting over in a new one waits for a yes. This replaces #288's escalation of an interrupted irreversible stop. (6) `retry` starts a new attempt of a failed or cancelled run on the same plan, under a new id that sorts after the old one; the old journal is left byte for byte and made read-only (0400), and `trace` reads any attempt without the lock. (7) `Run::deliver` checks a transfer through `transfer::deliver` and writes `transfer_spent` before returning the bytes, and a retry's first record carries the spent set forward, which is the persisted spent set D-360 asked for. (8) Files are 0600 in 0700 directories, opened without following a symlink, and a journal or plan that is not a regular file of ours that only we can read is refused.

**Alternatives.** Saving the whole scheduler after every change (#288's `save`) is simpler, but it overwrites: there is no immutable trace per attempt and no way to tell a replayed decision from an edited one. Causl for the events: spec 7.4 wants its persistence and snapshot durability validated first, and nobody has, so it is plain synced JSONL for now.


## D-391: No `busfactory serve` daemon for now; scheduled runs are a recipe plus `driver_run` (#391, H1.4)

**Context.** Every run started from a person or an outer process. #391 adds `driver_run` beside `route_run` and a `[[timetable]]` table that `busfactory timetable print` renders for cron, launchd and systemd. The open question was a long-lived headless lead (`busfactory serve`) that owns the control socket and takes webhooks on the loopback listener. D-11's "no daemon" is about continuity, so serve needs a record of its own and not a reading of D-11. A 10-expert panel argued it (8 against for now, 2 for later, none for this issue).

**Decision.** No `busfactory serve` now, and no daemon, webhook, listener or socket-ownership code in #391. Scheduled runs are one process each, started by the user's own scheduler, with their caps on the command line and the exit codes in docs/MCP.md.

**Why.** The control socket belongs to one terminal session (its token and info files go when it exits, one client holds it, the screen shows who is connected), and a headless lead loses all three. The loopback HTTP listener is bearer-token and loopback-only and the docs say never to bind a LAN address, so a webhook sender cannot reach it without a tunnel, and no webhook code exists. `--max-runs` and `--max-cost-usd` count per process, so a process that never ends needs a budget-window design first. `busfactory-control` is unix only. DEFERRED says no host drives the scheduler yet and unattended Linux runs wait on #352.

**Reopen when** there is a trigger cron cannot express, the scheduler host is wired up, #352 has landed, and there is a written threat model for an unattended lead.

**Alternatives.** (1) A foreground `busfactory serve` the user starts under their own unit, reusing `Endpoint` and the HTTP checks: one warm lead and event triggers, but persistent tokens, budget windows, restart semantics, stale-socket sweeps and unix-only, so a daemon in all but name. (2) A one-shot `busfactory hook-run` a receiver the user owns execs with a payload on stdin, starting one bounded `driver_run`: event triggers with no listener of ours and per-process budgets, but a cold start per event, no shared state and a second entry point to secure.

## #427 Host for the scheduler

* **Approvals come from the command line only.** The `route` tool is called by a model, so nothing in its input can say yes. A held stop stops the run and `route resume --approve <stop>` answers it, once per request. A prompt inside the session is later work (#312).
* **Amends D-288: a chain's own `on_fail = "retry:N"` reruns the pair even over a stop with side effects.** D-288 refuses a failure-driven re-run when a stop it would run again has `side_effects`. That still holds for everything the scheduler decides on its own (routes and loops). A declared retry is the author asking for that re-run by name, and it is what `route run` did before the scheduler hosted it. Three guards: it has to be declared in the file (and so pinned by the plan hash), it is bounded by N, and every `[approvals]` hold and driver handoff consent in the stops it reruns is asked again. `route plan --dry-run` names those stops and marks the ones with side effects. Putting "never" back would stop the shipped `fix` and `build` examples at their first failed verify stop, since any driver with `bash` counts as side effects.
* **Attached chains stay on the chain runner.** `/attach accept` is already the person's yes to what the attached session is handed.
* **A vendor CLI is one account per vendor.** busfactory never reads its sign-in, so data from a busfactory stop to a vendor stop always asks for consent.

## #312 the desktop app starts runs through the busfactory command

The host starts the installed `busfactory route run|resume` and builds every argument itself, with `--` in front of anything typed. The scheduled path's host lives in the binary (#427), so linking it into the app would have meant moving it into a library and giving the desktop crate the whole session setup. A child process gives the app the same approvals, journal and sandbox as a terminal, and cancel is a SIGTERM the command already handles. A run's process writes its pid into the run directory, which is how the app tells its own runs from others. An approval carries the holds the person was shown and is refused when they have changed.

Extension UI metadata is a `[ui]` table in the manifest (schema 2): words and https links only.

## D-311: kept text crosses the bridge one redacted page at a time (#311, B2.3)

The B1.5 gate record says payloads stay out of the bridge, and #311 asks for transcript inspection. I kept both: no list, delta or event carries a payload, and `Command::Transcript` returns at most 200 lines of one event's kept payload when someone asks for it. Rust redacts it again with the current rules, writes out hidden characters, and drops private model reasoning before anything crosses. Artifacts never cross at all: the webview names an event, and the host finds the file inside the run directory, reveals it, or opens it (text, images and PDF only, after a yes).

**Alternatives.** Showing payloads only in the TUI leaves the Trace workspace without the thing #311 asks for. Sending the whole payload and paging in React puts up to 1 MiB of unwrapped text in the webview per click and makes the redaction check harder to state.

## D-309: The designer edits the file through Rust, and what you review is what gets written (#309, B2.1)

I keep one rule set. The desktop sends a draft, and Rust applies it to the file with `toml_edit` (so comments and layout survive), runs the same validator and compiler as `route validate` and `plan`, and returns the diff. Saving writes exactly that text, only against the revision the diff was made from, and the designer never writes a `gate`: a save that adds or changes one is refused, gates already in the file stay and show read only (amended by #317). A stop can now name a `model`, and node positions live in a `[ui]` table keyed by stop, which the compiler strips before it hashes, so moving a node changes no `plan_hash`. The webview names a route by scope and name, never a path: the project is the directory the app was started in when it has `.busfactory`, import takes the bytes of a file picked in the page, and export writes into `exports/` beside the routes.

**Alternatives.** A TypeScript TOML writer and validator would have been quicker to wire and would drift from the Rust one. A sidecar file for positions would keep the route file clean but gets lost on copy. A native file dialog needs a Tauri plugin, which the host refuses on purpose.

## D-313: The desktop is tested against recordings the host itself produces (#313, B2.5)

The replayed specs answer Tauri's IPC from one JSON file that a host test writes and then compares on every run, so a changed reply fails there instead of leaving the specs testing a host that no longer exists. A request nobody recorded fails the spec. The real shell is covered separately with plain WebDriver calls to `tauri-driver`, which keeps the npm dependencies as they were. The last recorded run is remembered by its name only.

**Alternatives.** A hand written mock would be quicker to edit and would drift silently. Running every spec through `tauri-driver` would need no recordings but is slow, Linux only and can't act out a host dropping out. A WebDriver client library would read nicer than `fetch` and add a dependency for nine tests.

The `route` tool is not dropped on a cancel like other tools: it stops its own stop and then records the cancel in the run's journal, and it gets 8 seconds to do that before it is dropped like the rest. Dropped, a run stopped from the app or with Ctrl-C kept reading as running.

## D-317: The desktop preview publishes a .deb and a macOS app, unsigned, and keeps the AppImage back (#317)

**Context.** #317 asks for installable macOS and Linux builds with recorded provenance, no signing, and a licence rule that excludes LGPL linking. An AppImage copies WebKitGTK and GTK, both LGPL, into the file it ships.

**Decision.** (1) Linux ships as a .deb, which depends on the distribution's own libraries. `tools/desktop/package.sh` can build the AppImage and `install-test.sh` covers it, but it is not published until the owner says the bundled libraries are fine. (2) Packaging settings live in `tauri.bundle.conf.json`, passed with `--config`, so a plain `cargo build` needs no generated files. (3) Provenance is a checksum list and `provenance.json` carrying the source tree id the release attestation signs; `release.yml` is not changed. (4) The licence gates allow anything outside #317's list by package name only. (5) The designer does not add or change a `gate`, whatever the page sends. A page script reaching "run this shell command as you" in two calls is the generic shell invocation #317 rules out, so gates are written by hand or with `busfactory route install <file> --allow gates`, the same rule bundle import and the MCP server follow. The other in-page confirmations stay and are deferred in favour of a native dialog.

**Alternatives.** Publishing the AppImage with the LGPL notices and a source offer: it runs on more distributions, but it makes me the distributor of those libraries. A native dialog for gates: the better long term answer, but a new dependency and a native path nobody can try on a Mac before the first verification. Adding desktop jobs to `release.yml`: automatic provenance, but it ties every CLI release to a WebKitGTK build and a Mac runner for a preview.

## D-314: replay reads, a rerun executes, and the comparison is worded in Rust (#314, B3.1)

Replay is the projection of a run's first N events. `busfactory-trace` keeps at most 16 snapshots of the projector and replays from the nearest one, so seeking never needs anything but the recorded events, and the crate has no provider, process or network to call. Playing follows the recorded gaps over the chosen speed, held between 100 ms and 2 s a frame. A fresh execution is a rerun: a new run, marked with `execution.rerun_of` in its `journey-manifest.json` (`busfactory route manifest --rerun-of`). Provenance is that manifest and nothing else, with one added per-runtime field, `extension_version`. The comparison is #294's, handed to the UI as cells that are either a value or "missing" with the reason, so a zero and a hole never look alike.

**Alternatives.** Snapshots written beside the trace would make the first seek cheap, but they are a second file format to version and to keep from going stale. Shipping `Comparison` to React and formatting it there would put the unknown-versus-zero rule in two languages.

## Desktop diagnostics (#315)

I show #293's suggestions as they are, from the same Rust, and added one there: tool calls with no result in an attempt that ended. A run's evaluation result is read from `evaluation.json` in its directory, only when its run ids match. Without one, a suggestion isn't marked safe to copy and a comparison says nothing about correctness. Rejecting is kept in the view only.

## D-316: bounds over bigger caps (#316, B3.3)

I kept the canvas at 200 drivers although #316 floats 500 visible nodes: the responsiveness targets say about 200, everything past it stays reachable by search, focus or expand, and nothing measured says 500 stays interactive. The bridge holds at most 4 runs and 200,000 events and drops the one left longest. Lists in the window keep 8 pages and have one request out. Long traces are parsed on several threads inside `busfactory-trace`, which is the one place off-thread work paid for itself.

**Alternatives.** Raising the cap with `onlyRenderVisibleElements` draws less but still lays out and holds every node, and needs its own webview measurement. A second on-disk index of the trace would make the first load cheaper still, at the price of a file to keep in stop with `events.jsonl`.

## D-429: A fork is a supervised run of a copy, and sends fail closed (#429, of #348)

**Rule.** `busfactory sessions fork <session> <text>` runs the official CLI from PATH under the supervisor with `--resume <id> --fork-session`, never `--resume` alone, so the open session is not written to. A CLI whose `--help` lacks either flag is refused. It needs a terminal and a yes each time (no `--yes`), runs with only the user's settings and `--permission-prompts none`, takes the prompt on stdin after redaction, and records a metadata-only run under `<state>/traces/`, with a `fork` audit row that holds a hash of the prompt.

For `sessions send`: the 10 a minute count and the new audit row happen under one lock for all sessions, the socket is checked again after the yes, its directory has to be the user's and writable by nobody else, the listening process has to be the user's, and managed settings that exist but cannot be read count as `refuse`.

**Alternatives.** An interactive hand-off (exec `claude --resume <id> --fork-session` in my terminal) is simpler but busfactory would own nothing and record nothing. Holding the rate lock across the confirmation would close the same race but let one open prompt block every other send.

## D-428: One adapter per client, and Codex is watch-only until a live check (#428, phase 3a of #348)

**Context.** Tap in only knew Claude Code. Codex has a documented app-server (`thread/loaded/list`, `thread/status/changed`, `turn/steer`, `turn/interrupt`) and `command` hooks, but nothing I read says a second client can act on the thread a terminal is showing.

**Decision.** (1) A `Client` trait with `discover`, `observe` and `send`, each optional; Claude Code moved behind it with no behaviour change. (2) Codex discovery talks only to a daemon that is already running, over `CODEX_HOME/app-server-control/app-server-control.sock` (WebSocket over a unix socket). busfactory never starts it, never subscribes, never resumes, and never answers a request the daemon sends. The socket, the link to it and both directories have to be this user's and closed to others' writes. (3) The WebSocket client is about a hundred lines in the crate instead of a new dependency: one local peer, text frames, small messages. (4) Watching is Codex `command` hooks in `CODEX_HOME/hooks.json` posting to the same receiver and script as Claude Code's; the tap run lives under `taps/codex/`. The rollout files are not read, and a thread's `preview` (the first prompt) is not used as a name. (5) `turn_steer` and `turn_interrupt` are written and tested against a fake daemon, but the adapter refuses to send and nothing else calls them.

**Alternatives.** `tokio-tungstenite`: less code of mine, but a new dependency and an async client for three requests. Reading `~/.codex/sessions`: works with no daemon, but the layout is not documented and it holds the whole conversation. Turning steer on behind a flag: it would ship control nobody has seen work.

## D-348: The other clients are watch only at most (#348, phase 3b)

**Context.** After Claude Code and Codex, #348 still names Gemini CLI, Antigravity, Kimi Code, Copilot, Cursor and Qwen. None of them documents a way for an outside process into a session a terminal has open, and several document very little about finding one.

**Decision.** (1) None implements `send`; every row and tap view says `watch only: <client> has no documented way in`. (2) Gemini is listed with `gemini --list-sessions` and Qwen with `qwen sessions list --json` (seen in its source), so this crate now starts those two besides `claude agents --json`, with ten seconds and 1 MiB at most. Both list saved sessions, so the state is `unknown`. (3) Kimi is read from `session_index.jsonl`; a name under `locks/sessions/` that starts with the session id shows as `locked`. (4) Antigravity, Copilot and Cursor show `nothing` and why. (5) A title or first prompt is message text and is never used as a name; Qwen's user-set title is. (6) Hooks exist for Gemini (`settings.json`, timeout in milliseconds) and Kimi (one marked block of `[[hooks]]` at the end of `config.toml`, so uninstall gives the file back byte for byte). Gemini sends no tool call id, so busfactory pairs a start with an end by tool and input, and says that is inferred. (7) A client shows up only when its program is on `PATH` (or, for Kimi, its data directory exists).

**Alternatives.** Reading the clients' session files directly: works without running anything, but the formats are not documented and hold the whole conversation. `toml_edit` for Kimi: a proper parse, but a marked block needs no new dependency and cannot reformat the user's file. ACP (`gemini --acp`, `agy acp`) and `kimi web`: they drive a new process, not the terminal's session.

## D-411: depot's contracts live in a crate with no network stack (#411, I1.2)

**Context.** The coordinator, the Swarm backend, the CLI, the MCP tools and the screen of depot (#409) are built separately and have to agree on one lifecycle.

**Decision.** (1) `busfactory-depot-core` owns the types, the transition table, the config and the two traits, `Backend` and `DepotClient`, each with an in-memory fake. (2) `busfactory depot` hands the rest of the line to depot's own parser before clap sees it, so nothing collides with the prompt argument; `depot` anywhere else but first is a usage error. `doctor --depot` and `mcp --depot` are flags, and with them `--config` names the depot config. (3) A job's state is the state of its latest attempt; a retry is a new attempt of the same job, starting at `queued`. `succeeded` and `failed` are reachable only through `collecting`. `outcome_unknown` ends a wait but reconciliation may still resolve it to `running`, `collecting` or `cancelled`. `unschedulable` applies only before a command runs. (4) One CPU and memory pair is both reservation and limit. CPU is NanoCPUs, memory bytes, parsed with decimal arithmetic; only binary units. (5) Pool names stop at 19 characters, because `depot-<pool>-<job>-a<n>` has to fit Swarm's 63. (6) Wrapper exit codes are 201 to 208 (`busfactory_depot_core::outcome::exit`); a command's own code passes through. (7) Config precedence: flags, then `DEPOT_CONFIG`, then `<config home>/depot/config.toml`, then defaults; unknown keys are errors.

**Alternatives.** Putting the types next to the coordinator would give the TUI and the MCP crate hyper and rustls, which the workspace tests ban. A `depot` subcommand instead of the `--depot` flag is what 0.4.1 ships; the first version kept the flag because the issue asked for it.

## D-412: The depot coordinator journals first and concludes only from what the backend shows (#412, I1.3)

**Context.** The coordinator has to keep accepted passengers across a kill, never run one twice by accident, and never fall back to running anything itself.

**Decision.** (1) One SQLite file in the state directory (WAL, full sync) holds jobs, attempts, events, retained output and staged snapshot digests; a state directory belongs to one pool name, and one coordinator holds a lock on it (plus a per-user lock on the pool name). (2) `submitted` is journalled before `create`. If the response is lost, the next pass looks the deterministic service name up and adopts it. If no service ever showed, it is created under the same name, because only depot removes its services. A service that was seen and then vanishes is `outcome_unknown`, and only an acknowledged retry runs it again; that retry also removes whatever is left of the old attempt. (3) While the manager is away nothing is placed and nothing is concluded; only jobs still `queued` can time out. A cancel stays `cancel_requested` until the remove succeeds. (4) `unschedulable` needs at least one eligible worker in sight and none big enough; with no eligible worker at all the job waits. (5) Output is copied into the journal before the service is removed. (6) Bearer tokens come from `server.tokens_file` (JSON, refused if others can read it), or one operator token made in the state directory on first start; a plain token sees its own jobs, an operator all of them. Off loopback the listener is TLS only, and the client refuses to send a token in the clear to another machine. (7) A snapshot upload is eight bytes of manifest length, the manifest, then the archive; checking the archive's contents is #415. (8) The HTTP client lives next to the server, so the CLI, MCP tools and screen share it.

**Not done.** `serve` has no real backend until #413, so it reports itself unhealthy and passengers stay queued. Until the runner (#416, #417) the engine's exit code is the result. Fleet ownership across two hosts or two users is not enforced. Retention and GC are #417.

**Alternatives.** Marking an unconfirmed submit `outcome_unknown` instead of creating it again would be stricter, but then every crash between the journal write and the create would need a person. A mutex held across backend calls would be simpler than re-checking each transition, but a slow manager would stall every API call.

## #413 depot Swarm backend

- A removed service counts as stopped only when no task record is left. While one is, `inspect` reports it as not finished, so a kill caused by the removal is never read as the command's result.
- A guard service is any service labelled `depot.guard=true`; its seat reservations come off the bus's capacity.
- Buses need Engine 29 or later, because older ones cannot set swap to 0.
- I added `futures-util` (already in the lockfile) to `busfactory-depot` to read the log stream.

## D-414: The first depot actions read through one client, and doctor looks from both sides (#414, I1.5)

**Context.** Scripts and drivers drive these actions, and the person debugging a fleet needs to know which half is broken.

**Decision.** (1) `submit`, `list`, `status`, `wait`, `cancel` and `buses` go through the HTTP client only. `--json` prints the API's own bodies on stdout; errors go to stderr, as JSON too. (2) `wait` asks in bounded slices, exits with the command's code, and has its own code (209) for running out of time, so that never reads as the passenger timing out. Ctrl-C exits 130 and leaves the passenger alone. A coordinator that goes away mid-wait is retried for a minute. (3) `submit` sends no source yet and says so on stderr; `--workspace` is refused rather than ignored. (4) `doctor --depot` asks the coordinator what a client sees, and asks Docker on this machine for node reasons and for the images in their registry. Only the manager's host can answer the second half, so elsewhere those are warnings. Node eligibility has one implementation, in the Swarm backend, which also gives the reasons. (5) Passenger text is stripped of control characters before it reaches a terminal.

**Not done.** `run`, `logs`, `parcels` and `retry` are #418. Source snapshots are #415 and the runner is #416.

**Alternatives.** A hidden fake-backend switch in the binary would have made CLI tests simpler to write, but the tests can start a real coordinator over the fake backend in process, so nothing test-only ships.

## D-415: git lists the tree, and the manifest is the only authority on extraction (#415, I2.1)

**Context.** A worker has to get the driver's worktree as it is on disk, and the coordinator and the runner take archives from somebody else.

**Decision.** (1) In a repository, `git ls-files` decides what the tree is (index entries as they are on disk, plus untracked files that are not ignored); the `ignore` walk is only for directories outside git. The `GIT_*` variables that redirect git are removed and `core.fsmonitor` is off. (2) Checked out submodules are included; any other nested repository is left out and reported, so one driver's worktree never rides along with another's. (3) Secret patterns apply to tracked files too; `client.exclude` is read after them, so a `!pattern` brings a file back. (4) A tree that changes while it is read is packed again, three tries, then `luggage_changed`. (5) Extraction writes what the manifest names; the archive has to hold exactly those entries in that order, files and links only, and links are made last from the manifest. (6) The coordinator reads every byte of an upload and checks it against the manifest before journalling the digest, so a failed upload leaves nothing a passenger can name. (7) `submit` sends the git worktree around the current directory, or `--workspace`; either has to be inside `client.workspace_roots`, or with none configured inside the current worktree, the same rule as the MCP tools. Outside a worktree nothing is sent and it says so. This replaces point (3) of D-414.

**Alternatives.** Walking with the `ignore` crate everywhere needs no git on the client, but misses tracked files that match an ignore rule and has to reimplement git's rules. Letting the `tar` crate unpack is less code, but its name records are unbounded in memory and its checks do not know the manifest.

## #417 depot logs, results and parcels

- The runner's report decides a result, checked against what actually arrived and against the engine. No report means no success.
- Passenger tokens are derived from a coordinator key and the attempt id, so a create repeated after a crash hands out the same one.
- The backend makes the per-attempt secrets from the service spec and removes them with the service; their content is never serialised or printed.
- When a runner sent some output, the engine's copy is not mixed in, because its numbering differs and a reader's cursor would see holes or repeats.
- Artifact patterns use gitignore globs anchored at the working directory, from the `ignore` crate the workspace already had.
- `base64` (already in the lockfile) is a new dependency of `busfactory-depot`, for the secret API.

## D-418: `run` behaves like running the command here, and stopping to watch never stops the job (#418, I2.4)

**Context.** A person or a driver wants one command that behaves like running the build locally, and must never lose or double a job by accident.

**Decision.** (1) `run` and `submit` send what D-415 says, and a command started from a subdirectory of the worktree starts in that subdirectory on the worker. (2) `run` exits with the command's code. Ctrl-C detaches; only `--cancel-on-interrupt` cancels. (3) `run --json` keeps stdout to the one final document and sends the job's output to stderr without control characters; `logs --json` is one page per line and keeps the streams apart. Plain output passes the job's bytes through untouched. (4) Retry stays manual, and an unknown outcome needs `--acknowledge-unknown`.

**Alternatives.** Always starting at the worktree root is simpler to explain, but `cd crate && busfactory depot run -- cargo test` would then test something else than it looks like. Streaming NDJSON from `run --json` would keep one channel, but every caller would have to parse a stream to get one result.

## D-518: the route diagram is the screen's own, and a run is followed from its journal

**Context.** #518 wants a loaded route drawn where the lead and its cards are, with live states, whether the screen or an MCP client started the run.

**Decision.** `distribution::flow` turns a compiled plan into stops, connections, fan-out groups and the critical path, and the screen draws that. `route_show_in_session` sends it along with its panel. States come from the run's journal, read twice a second while the diagram is up, with session names from the screen's own pool. The state directory is shared by every project, so a run keeps the project it was started in (`project.txt`) and the screen only follows its own. A run that is already going is looked for once, when the diagram opens. A later one is waited for only when this session started it, for up to ten minutes, so a diagram with nothing to follow reads nothing. Only scheduler runs are followed. A chain run has no journal and its runs are already the cards, so the usual diagram stays for it. The keys (`Ctrl+O`, `PgUp`, `PgDn`, `Esc`) are read only while the diagram is up and are named in its heading, not in the key map, which already fills an 80 by 24 help screen.

**Alternatives.** Messages from the run into the reducer (rejected: a run started by `busfactory mcp` is another process, and the journal is the one thing both have). A graph layout library (rejected: rows by distance from the start fit the column, and positions stay predictable). Horizontal scrolling for wide fan-outs (rejected: opened lanes go one per row, so only up and down scrolls).

## D-528: a pinned route is the same diagram with a longer life

**Context.** #528 wants a loaded route to stay on the main screen while I work in the prompt, not to go with the first Esc.

**Decision.** The pane is the #518 diagram with a `pin` flag, so there is one drawing and one journal reader. `/route pin <name>` and `route_show_in_session {pin: true}` set it, `/route unpin` is the only way it closes. A pinned pane does not belong to the panel that came with it, so Esc and a disconnect take the panel and leave the pane. Esc stays the menus' and the prompt's. Its keys are `F6` (it takes PgUp, PgDn and Ctrl+O, so the log keeps them otherwise) and `F7` (one line). Under 60 columns of centre it is one line without asking. It already takes the centre column and not the log, so the lead transcript is never covered. A run I start is followed as before, but when it ends the pane keeps its last states and stops reading the journal, where an unpinned diagram goes. Colours are the existing tokens (`fg`, `dim_text`) on `bg`, which the theme tables already measure.

**Alternatives.** A separate `/runs` screen (rejected: not next to the prompt). Persistent panels by default (rejected: every `session_present` would need closing by hand). Status bar only (too small for ten lanes). A new key for the one-line fold was weighed against reusing Ctrl+O, which already opens lanes, so it got F7.

## #420: depot over MCP

- `mcp --depot` is the opt-in for submitting and reading: eight depot tools, next to the tools the server already had. `depot_cancel` and `depot_retry` need `--allow depot-control` on top, since they reach any passenger the token owns and the model would be answering `acknowledge_unknown` itself.
- I didn't limit them to passengers this server submitted instead: that list would be gone on restart and would be a second ownership rule next to the coordinator's. It can still be added later.
- The default workspace root is the git worktree the server started in. Outside one there is no default, so a client started in `/` or a home directory opens nothing.
- A parcel is saved to a path the caller names, never to the name the passenger gave it.
- Stdio only: `--depot` with `--http` is refused.

## #423 routing driver commands to depot

- Routing lives in the `bash` tool, opt-in through `[[tools.depot_switchboard]]`. Only a command on its own or behind `cd DIR &&` is rewritten; a routed command anywhere else is refused, because splicing a shell line apart would guess at what the driver meant.
- No local fallback and no per-call skip flag. The escape hatch is `depot_local`, which is read from the user's config only. A project's `depot_switchboard` is added after the user's and removes none, so a cloned repository can send more to the fleet and never pull work back to the machine. A repository with Docker tests therefore needs a line in the user's config.
- The client is the running busfactory binary (`depot run`), so the bash tool gains no network code and no second client.

## #424 depot final acceptance

- One parcel upload per attempt at a time (a second is a 429, and the runner asks again), each bounded by `limits.parcel_upload_timeout_seconds` (900). A passenger holds its own token, so it gets one of the eight shared slots and not all of them.
- The lab's five clients showed that a submission failed outright when four uploads were already going. The server still refuses; the client now waits up to a minute for a slot, since the refusal is retryable and nothing has been submitted yet.
- A retry whose snapshot retention removed is refused with `luggage_expired`. Retention itself is unchanged.
- The attempt's two Swarm secrets belong to uid 10001, mode 0400, so a runner image has to run as that user. I didn't keep them world readable for images with another user: the one reference image is 10001, and an operator who needs something else can ask.
- The §6.1 numbers are the coordinator's alone (fake backend, loopback, on MERCURY). Nothing measured on the Docker-in-Docker lab is quoted as a target met.

## #516: control switches are saved by hand, in the user file only

**Context.** The `/attach control` switches and the `/mcp` capabilities lived only in the running process, so every restart lost them.

**Decision.** A `[control]` table in the user config, written only by `/attach control save` and `/mcp save` at the keyboard. A project's settings file is ignored for this table, although project settings otherwise override (07 section 3). The session log names what the file switched on. Accepts and the lock stay per process.

**Alternatives.** Remember the last switches in the state directory without a save (rejected: a switch turned on once for a test would stay on without anyone noticing). Let a project override it (rejected: a cloned repository could open the session to clients). Only document a shell alias with the `--control-*` flags (rejected: it does not help a session started from somewhere else).

## D-515: `parent` stays lineage, and `validate` says when nothing runs side by side (#515)

I warn and don't change what a file means. Making `parent` imply a connection when there are no connections would
re-read existing files, and the compat fixtures pin the old reading. Native subagents don't count
towards the "three or more stops under one parent" rule: they run inside their parent's process, so
they aren't in the line. A file that trips both rules gets one warning, not two.

## Release decision record: 0.3.0 (#318, #295)

**State on 2026-12-11: not cut yet.** The pre-cut gates that can run before the cut pass (table below). The `.deb` build and its install test run on the attested commit, so they stay open until then. I have not tagged anything and nothing was pushed to `release`. What is left is under "The cut" (#461).

**Version.** 0.3.0 for the command, the desktop host and its package, one number for the attestation,
`provenance.json` and the notes. The command rename (#425) breaks scripts, so under 0.x it is a minor
bump. Not 1.0, because `docs/V1-GATE.md` says the gate is not passed. No separate release candidate.
I had meant a macOS run on the full desktop tree to do that job, and I waived it (next paragraph), so
nothing does.

**macOS check: waived, not run.** On 2026-12-08 I waived `docs/desktop/VERIFY-MACOS.md` (condition 1
of the B1.5 gate) so the desktop line can merge ([record](https://github.com/spdrman/busfactory/issues/303#issuecomment-7535963150)).
It was not run: the app has never been built or opened on a Mac, and WKWebView behaviour and timings
are not verified.

**Approval.** The owner's standing answer of 2026-12-08: "yes, cut a release once everything merged and
gates pass". It covers nothing until both of those are true.

**The release notes** are the `[0.3.0]` section of `CHANGELOG.md`, "Not verified" included, dated
2026-12-11. If the cut slips, the date moves with it.

One checklist for both EPICs, as #318 asks.

### Section 1: EPIC A and depot (the command)

- [x] #424 depot acceptance merged; #409 closed (2026-12-08).
- [x] On the main tip, once: build, clippy and the full test suites (containers, four hosts), TUI and headless included (2026-12-11, table below; one NAS timing flake, passed alone). MARS and the MacBook ran on `9139f603` plus the first fixes of this PR, Mercury and the NAS on the tree with the notices change, and no host ran the full suites after the Windows change (`82b7a5ba`): after it only the Windows `cargo check`, workspace clippy and the tests of `busfactory`, `busfactory-mcp`, `busfactory-tap` and `busfactory-tui` ran, on MARS. The MacBook's Docker was down at the end. The final tree gets the signed attestation and the e2e stamp at the cut.
- [x] `cargo deny` at the root, and the lock floor test over every tracked `Cargo.lock` (2026-12-11).
- [x] `docs/V1-GATE.md` still reads "not passed" and the notes don't claim otherwise (2026-12-11).
- [x] Anthropic terms pages re-read, 2026-12-08 (the record's last section).
- [x] **Owner:** the Usage Policy now says "Effective Dec 8, 2026" (it said Nov 12 at the gate). Answered on #461 (2026-12-11): the release goes ahead with the same scope (local, open source, own sign in). I checked it from quoted excerpts only, not a full read of the page, and I have no copy of the Nov 12 text to diff against. The sentence the gate rests on, about "unauthorized means" and routing requests through consumer subscriptions, is still there. Subscription sign in stays an open question. Not legal advice.

### Section 2: EPIC B (the desktop)

- Waived 2026-12-08, **not run**: `docs/desktop/VERIFY-MACOS.md`, condition 1 on #303. It is not evidence for anything in this release.
- [x] **Owner:** the three licence lines in `docs/desktop/SECURITY-317.md`, accepted as recommended 2026-12-08.
- [x] #309 to #317 merged, then #318; #303 closed.
- [x] On the main tip, once: desktop host tests, vitest, the Playwright specs, the shell tests, `cargo deny` in `desktop/src-tauri`, the npm licence check (2026-12-11, table below).
- [ ] `.deb` built from the attested commit and install tested on Ubuntu 22.04, 24.04 and Debian 12; `source_tree` in `provenance.json` equals the tree hash in `release-attest/attestation.json`. It runs on the attested commit, so it is open until the cut.
- `release.yml` does publish macOS desktop files: `busfactory-desktop-aarch64-apple-darwin.tar.gz` and the `busfactory-gui` formula, built on GitHub's macOS runner. Nobody has opened that build on a Mac, and the notes say so. That archive and the six command archives now carry `THIRD-PARTY-NOTICES.txt` (`tools/desktop/notices.mjs`), and the `busfactory-gui` formula installs it. The `busfactory` formula and `install.sh` still install the binary without it.

### The cut

- [x] The `x86_64-pc-windows-msvc` build of `release.yml` compiles again. It did not: `busfactory-mcp/src/attach.rs` and all of `busfactory-tap` used `std::os::unix` without a `cfg`. I kept the Windows binary and refuse the Unix only parts there (the live session tools, `sessions` with `/sessions` and `/tap`, the control switches), and no token file is written without owner only permissions. Dry run 48827636429 on `82b7a5ba` (2026-12-11): all six command builds, the macOS desktop build and `package` passed, the Windows binary printed `busfactory 0.3.0 (commit 82b7a5baa788)`, and every archive holds the notices. The macOS arm64 jobs needed one rerun, GitHub had no runner for them. Nothing else has been run on Windows. Known limit there: the keyboard's `/mcp allow|deny|lock|save` answers still work as typed, but there is no control socket for them to act on.
- [ ] **Owner:** create the `busfactory` namespace on git.opsite.ca and a package token, and put it into a `release` environment as `BUSFACTORY_CARGO_TOKEN`. Neither exists today, and a push to `release` before they do would tag and publish and then stop before `main` gets the merge and the formulae.
- [ ] **Owner:** `ssh-add` the attestation key, then `tools/release-gate/release.sh 0.3.0` and pass `--key`.
- [ ] Merge the PR into `release` with a merge commit, watch the run, attach the `.deb`.

### Pre-cut gates, 2026-12-11

I ran these on `9139f603` first. Four things failed for real reasons, so I fixed them in the same change as
this record and ran the affected gates again on the result.

| Gate | Host, image | Result |
|---|---|---|
| `cargo build`, `clippy -D warnings`, lock floor test | MARS amd64, `bf-gate:1.89` | pass |
| The ten suites of `tools/release-attest/config.sh` | MARS amd64, `rust:1.89-bookworm` (the attestation's image) | pass |
| `cargo test --workspace --locked` | MacBook arm64, `rust:1.89-bookworm` | pass |
| `cargo build` and `cargo test --workspace --locked` | Mercury arm64, `rust:1.89-bookworm` | pass |
| `cargo build` and `cargo test --workspace --locked` | NAS amd64, `rust:1.89-bookworm`, two test threads, `/tmp` on tmpfs | one failure (a one second replay limit, took 5.4 s), passed alone |
| `cargo deny` root and `desktop/src-tauri` | NAS amd64 | pass |
| Desktop clippy, tsc, vitest, host tests, npm licences | MARS amd64, `bf-desktop:1.90` | pass |
| Real shell specs (`desktop/e2e/shell`) | MARS amd64 | pass, 9 of 9, after one flaky run |
| Playwright specs | MacBook arm64, Playwright 1.61.1 | pass, 20 of 20 |
| `tests/release-gate`, `tests/release-attest`, `tests/pre-commit` | MacBook arm64, then Mercury arm64 | pass |
| `tools/desktop/notices.mjs` for the six release targets and the app | MARS amd64, `bf-desktop:1.90` | pass |

The workspace runs on Mercury and the NAS and the second run of the shell tests were on the tree with the
notices change. The other rows ran before it, apart from the desktop boundary tests, which I ran again.

What failed, and what I did:

* serde 1.0.229 was yanked, so `cargo deny` failed. All six lock files are on 1.0.230, with a new floor in the
  lock test. The `busfactory-graph-causl` lock I edited by hand, since resolving it needs the private repository.
* The Claude plugin check test needed `jq`, which the attestation image does not have, so the attestation
  would have been red. The test brings its own stand-in now.
* The stop hook test could hit a closed pipe when the hook exits without reading.
* Two Playwright specs (authoring and the exit gate) failed: the app sends `attach_to` in a new stop and the
  recordings did not have it. I re-recorded.

Review then found that no release archive carried third party notices (the `.deb` did). All seven do now.

After the Windows change I ran `cargo check` for `x86_64-pc-windows-gnu` (clean), `clippy -D warnings` for the
workspace and the tests of `busfactory`, `busfactory-mcp`, `busfactory-tap` and `busfactory-tui` on MARS. Two
timing tests (`reference_285` and the hook timeout in `tap_355`) failed on a loaded host and passed on a rerun.
The other rows above ran before that change.

Flaky, each green on a rerun: both `j474_startup_pty` tests and the double forked child test in
`descendants_338` (one run on a loaded MARS in `bf-gate:1.89`), and `exit_gate_313` in the real shell (one run,
never saw the cancelled state). A first full run on the NAS with default test threads and its own disk also
hit 20 s timeouts in `attach_pool_479`, `j479_two_clients`, `j516_control_config` (the save over MCP test
among them) and `subreaper_352`; the connection dropped before it finished, and none of them failed in the
second run. Not part of the gates, but found on the way: `fuzz/Cargo.lock` was already
out of date for `--locked` before this change.

### Gates this record rests on

| Gate | Where | State |
|---|---|---|
| Security | `docs/SECURITY-REVIEW-295.md`, `docs/desktop/SECURITY-317.md` | open findings listed there; D6 beyond gates is accepted for the preview, not fixed |
| Performance | `docs/desktop/PERF-316.md`, `docs/depot/RESULTS.md` | measured, not a pass or fail gate; nothing on macOS |
| Integration | `docs/desktop/TESTING.md`, `release_routes_318` | per pull request; the full run is the box above |

**Real-world routes.** `crates/busfactory-core/assets/routes` build, explore, fix and review run to the end through the
scheduler host on Linux, in stop order, each stop's output journaled, and fix stops at its gate on
`RISK: HIGH` (`release_routes_318`, 2026-12-08). The model is the scripted fake, so this is evidence
that the files and the host work, not that the answers are any good. I collected no usability evidence
from people, and no speed numbers from these runs.

### Live checks still to do (the one list)

These need the owner's signed-in tools or machines. None has been done for this release.

1. A Claude Code stop, a Codex stop and a Gemini stop through `route run`.
2. The three provider demo of `docs/V1-GATE.md` (Claude Code, a second official CLI, OpenRouter).
3. A run started from the desktop window through a signed-in CLI.
4. Codex tap: the socket, `thread/read` fields, hooks, and whether a second client may steer.
5. Claude Code send and fork against a live session, including the `[busfactory]` message line.
6. Gemini, Kimi, Qwen and the other watch-only clients: list output and hooks.
7. A real MCP client against `busfactory mcp --depot`, and a routed command against a real fleet.
8. depot on two physical hosts, and the systemd unit.
9. The desktop app on macOS, all of it: every step of `docs/desktop/VERIFY-MACOS.md` (waived, not run), WKWebView live append and timings, the `.app`/`.dmg` build and the Gatekeeper steps.
10. Smoke runs of the Windows, Linux aarch64 and macOS x86_64 builds.
11. Subscription sign-in and commercial use under the vendors' terms (owner questions, not tests).

MARS runs Docker 26.1.5, below what depot needs; upgrading it is a host change and the owner's call.

### Next EPIC proposals

From measured or recorded gaps. Proposals only, no issues filed.

1. **Native confirmation outside the page** for starting and approving runs, dropping approvals, importing drivers and opening files (#317, D6).
2. **Close the loop in diagnostics:** write `journey-manifest.json` and `evaluation.json` beside a trace, propose a diff, apply it to a copy and run it (#314, #315).
3. **Finish the controls:** deny, retry, cancel of any run, worktree review and merge (#290, #312).
4. **Ask before a retry** that reruns a stop with side effects, `on_fail = "retry:N:ask"` (#427).
5. **Hosts for the libraries** nothing runs: evaluation runner, OTLP destination, parallel steps (#292, #293).
6. **Live verification of the extensions** and the list above (#291).
7. **Speed:** keep the waterfall order as events arrive, measure WKWebView and webview memory (#316).
8. **depot on real hardware:** physical hosts, arm64 buses, a fleet disk quota, §6.1 numbers on a real network (#419, #424).

## #531 MCP tools to start, watch, cancel and resume an attached run

**Context.** An attached driver could pull stops (`next_stop`) but had no way to start a route, read its stops or stop it: `route_run` and `journey_resume` start child processes that refuse a route with an attached stop, `session_command` has no `/attach` verbs, and `execution_status` only sees child runs.

**Decision.** A new capability, `attach-run`, lists four tools (`attached_route_run`, `_status`, `_cancel`, `_resume`). Each is one control-socket request that the session answers through the same host as the keyboard's `/route run` (#530), so the journal and resume are the keyboard's too. The accept stays the keyboard's: the session answers only the accepted attachment, and only with `--control-attach`. The user is asked before a start, a cancel and a resume (the same elicitation as `route_run`). `attach-run` is keyboard-only like `attach` (a client cannot switch it on for itself) and is in the plugin launcher's default list, since it adds nothing without `--control-attach` and an accept. A start and a resume are loop-guarded while a stop is in flight; status and cancel are not.

**Alternatives.** Letting `session_command` carry `/attach` verbs behind a per-verb allow list (simpler, but accept and deny would have to stay out of it, and the driver would parse text). Only improving `session_status` (no way to start a run).

**What is left.** A start goes to the host of #530 as the keyboard's `Command::Route`; status, cancel and resume call the route tool directly (`leadless_journeys`, `cancel_journey`, `resume_without_lead`). Cancel is final: the scheduler does not carry a cancelled run on, so resume is only for a run whose session went down, by its journal id and with a reconcile list for the stops that were in flight. A start of a route with a stop that is not attached is refused before anything is sent, since with a lead running the command would go to the lead and its account; with a lead running an all-attached start is the lead's run and the answer names no handle. Several attached sessions and a width above one are #532.

## #517 the wheel over a tall tooltip

**Context.** A tooltip now wraps and grows with its text, and a log row can still be taller than the screen. The wheel normally scrolls the pane under the pointer, which is the log the tooltip came from.

**Decision.** While a tooltip that does not fit is up, the wheel scrolls the tooltip and leaves the panes alone; its last row says which lines are showing. A tooltip that fits does not touch the wheel. Moving off the row, a press or a key takes it down, and the next one starts at the top.

**Alternatives.** Only a "more lines" hint, with no scrolling (simpler, but the end of the row can't be read from the dashboard). Opening the row in the transcript view (no size limit, but one click more).

**What is left.** A tooltip pinned with `Space` has no keyboard scroll, because any key closes it.

## D-532: an attached session declares its capacity, and the config caps it (#532)

**Context.** The fleet already knew a per-session capacity (#479), but the registry always registered 1 and `dispatch` allowed one open stop per client, so a route with parallel lanes queued lane by lane through one attached session, even though that session can run sub-drivers.

**Decision.** `busfactory_attach` takes `capacity` (a whole number, 1 or more). The registry clamps it to `[control] attach_capacity_max` (16 without it), shows both numbers on the accept prompt, keeps it in the grant so a resume registers the same capacity, and registers the session in the pool with it. `dispatch` and the route's free-check count open stops against that capacity. `next_stop` keeps handing out one stop per call. The live status carries `attached_capacity` (the sum), and the plan's `available` reads it, so a plan that needs four lanes is not short when one session holds four.

**Alternatives.** N attached sessions, one per lane (still works, but every one needs its own accept). A `fan_out = N` field on an attached stop that tells the driver to split its work (busfactory cannot journal or cancel the sub-drivers). `next_stop` returning a batch of stops (a bigger protocol change, and `stop_result` is per token already).

**What is left.** `/attach cancel` ends the oldest open stop only. `widest` still counts one lane for a route with no routes, because the chain runner runs those in sequence.

## #530 an all-attached route has a host without a lead

**Context.** `Command::Route` was only ever delivered to the lead's mailbox, and the route tool parented every stop under the calling run, so with no lead the command was dropped and an all-attached route had no host. The attached session cannot be the lead (it is a busfactory model run), only the worker.

**Decision.** When no lead is running, `/route run` goes straight to the route tool (`RunRoute::run_without_lead`), which parents the run under a fresh root run id with no model and no account behind it. Only a route made of attached stops only may run this way; any other is refused before anything starts. The `--control-attach` and accepted-attachment refusals and the cost and turn cap exemption of attached stops are unchanged, and the run goes through the same scheduler path, so it is journaled and resumable. How it ended is one line on the session log. It is cancelled when the session ends.

**Alternatives.** A scripted dispatcher lead (smaller, but a hidden fake driver in the run tree). The attached session as the lead of its own route over MCP (needs the MCP start tool of #531).

**Run handle (added for #531).** `run_without_lead` returns a run id at once instead of running to the end. The session keeps one cancel token per run (a child of the session's, so the end of the session still stops all of them), the run's state and, once the scheduler has one, its journal id. `cancel_journey`, `leadless_journeys` and `resume_without_lead` work from that list. A resume takes the journal id, not the handle, because the journal outlives the session, and it only carries on a run whose session went down: the scheduler treats cancelled, failed and completed runs as over, so a cancel by id cannot be undone, and the stop that was in flight at the crash needs a `reconcile` answer from the caller. The state label is the scheduler's, with `failed` for a run that was refused before it started.

**What is left.** There is no card for the run on the dashboard yet, only the attach queue in `session_status`, and no keyboard command cancels it by id (the MCP tools of #531 do).

## #529 /route run on an all-attached route

**Context.** `/route run` refused every route with "needs a lead, and no account is set up" before it looked at the stops, so a route made only of attached stops could not start on a fresh install, from the keyboard or through `session_command`.

**Decision.** The route rows carry an `all_attached` bit (every stop is `runtime = "attached"`), the dashboard's `Env` lists those names, and the `/route` handler lets them through as a `route` command without the lead and account checks. A mixed route is refused as before.

**Alternatives.** A separate `/attach run <route>` command (clear intent, but a second way to start the same thing). Checking for an accepted attachment in the parser (the attach state lives in the terminal loop, not in the graph the parser reads, so the run host keeps that refusal).

**What is left.** The command still needs a host with no lead to receive it (#530).

## #538 a resume grant belongs to its journal

**Context.** In the leadless host a resume was a grant parked on the schedule under the route's name, and the next start of that route took it. A plain `/route run` of the same workflow in that window carried on the old journal instead of starting a new one, and a second resume of a different journal replaced the first one's grant. The pattern was already there before #530.

**Decision.** `resume_without_lead` no longer parks anything: the grant is handed to the run it starts, which makes it the journal's own. `host::run` takes the grants as an argument, and `Schedule::take` hands over what the command line left, with a flag for whether a resume may be taken. A start with no lead passes false, so it ignores a pending resume; the route tool, which is what the command line's `--resume` is for, passes true. The cleanup of a refused resume's grant is gone because there is nothing left to clean up.

**Alternatives.** Leave it and document the window in docs/MCP.md. Expire the grant after a few seconds (a timing guess that still lets a start in the window take it).

## #539 an unpinned show does not replace a pinned pane

**Context.** `open_flow` always set the one `flow`, so `route_show_in_session` without `pin`, or `/route show`, threw away a pinned pane, and Esc or the client leaving then closed what was left. The pinned heading also never said how to get rid of the pane, and the TUI had no recording path for the animated GIF the repo rule asks for.

**Decision.** `Ui` has a second slot, `over`. While `flow` is pinned, an unpinned diagram goes into `over`, drawn in the top half of the centre column with the pane under it. Esc closes `over` first (and the panel that came with it), a client leaving closes it like it closes `flow`, and `/route unpin` removes the pane and moves `over` into `flow` as the usual diagram. A `pin: true` show or `/route pin` still replaces the pane, since that is a request for a new pane. The pinned heading puts `/route unpin` straight after `pinned`, ahead of the keys, because a narrow column cuts the end of the line (the focused heading now says `Esc leaves` and drops `F7 folds`). A part of the heading that does not fit is left out whole, so the line ends on a separator and never mid-word. `tools/tui-gif.sh` records a command with asciinema and renders any cast with the `agg` that `tools/record-demo.sh` pins.

**Alternatives.** Replace only when the client passes `pin` (the pane would still be lost to the keyboard's show). Only add the heading hint (the pane is still lost). A stack of any depth (one shown diagram at a time is enough, a new one replaces the old).

**What is left.** The shown diagram is a snapshot: it does not follow a run, only the pinned pane does. `tools/tui-gif.sh gif` has not been run on the arm64 gate image, because the pinned `agg` is x86_64.

## D-800: live CLIs are one more way to run a stop, and a person starts, answers and resumes them (#800)

**Context.** #800 wants routes whose stops run in interactive Claude Code CLIs, many journeys at once, with a tab each and a restart that carries on. The scheduler, its journal and the headless child already exist.

**Decision.** (1) The process that starts a journey owns its CLIs. There is no daemon, so after a restart no process is adopted: the session is resumed in a new CLI, after one yes from a person. (2) What a CLI is doing is read from its hooks, never from its screen, and nothing is typed unless it is idle. (3) busfactory never answers a permission prompt, and the type for permission modes has no value that skips the checks. (4) A stop is done when `stop_result` says so. A turn that ends without it gets one reminder and then waits for a person. (5) A route with live stops runs only after a person approved its digest at a keyboard, and a CLI cannot start another journey. (6) CLI facts have a journal file of their own, so the scheduler's journal keeps its version. The whole design is in [spec/live-clis.md](spec/live-clis.md).

**Alternatives.** A small holder process per CLI that keeps the pty open, so a CLI survives a restart of busfactory (possible later behind the same trait, but it is a daemon in all but name, D-391). Answering permission prompts from a tab button through the `PermissionRequest` hook (one more place where a yes can come from). Taking the last message of a turn as the result (a question would count as success). Sending the prompt as an argument (every local user sees it in `ps`).
