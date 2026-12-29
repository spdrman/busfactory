# RY-16: Rigyard naming and migration plan

Pins: Depot main `a773aaf`. Nothing in this folder renames anything: it is a plan plus the lists behind it. Evidence kinds are kept apart: **INSPECTED** is read in source at the pin (permalinks in [rename-classification.csv](rename-classification.csv)), **TESTED** is something I ran (only the name lookups, see [name-availability.md](name-availability.md)), **PROPOSED** is this plan, **UNKNOWN** is what I could not read. No test in this plan has been written or run.

`rigyard` is the **working name**, chosen by the rubric and decision rule recorded in [name-availability.md](name-availability.md) under the review-panel rule of #852, not by the owner. It is not a reservation and not a rename. Two runners-up are on record there (`yardrig`, `rigyardctl`).

### How the working name is used

The name appears in this folder only as the word `rigyard` (and `RIGYARD_`, `rigyard_`, `rigyard-`) in the proposed-name column and in the text. Every proposed name is derived from it by one of four patterns (command and crate `rigyard`, tool and metric prefix `rigyard_`, environment prefix `RIGYARD_`, config folder `rigyard/`), so a different working name is one search-and-replace over this folder plus the rename of the other tickets' text. Nothing is published or reserved under it.

## What I found at the pin

- Depot has no binary of its own. `busfactory depot <action>` is a word the `busfactory` binary hands the rest of the line to (crates/busfactory/src/main.rs:69-97), and the clap parser calls itself `busfactory depot` (crates/busfactory-depot/src/cli.rs:17-19). So a `rigyard` command can be the same binary under another name.
- 551 files carry the word, in their content or their path ([rename-classification-files.csv](rename-classification-files.csv): 447 rename, 28 alias, 76 keep). The 87 named surfaces behind them ([rename-classification.csv](rename-classification.csv)) split into 38 alias, 30 rename and 19 keep. The word shows up in 30 CLI actions, 16 MCP tool names, 3 control-socket ops, two config files plus one per project, a `[depot]` table and two `tools.*` keys, 71 distinct `DEPOT_*` variable names, a journal, the Swarm names, 3 crates with one runner binary and 16 docs.
- **MCP dispatch is a prefix match** on `depot_` (crates/busfactory-mcp/src/lib.rs:478 and :639), so new tool names are not just an extra list entry.
- **The journal has no depot in any file, table or column name.** The rename risk is not names, it is versions: `store::open` refuses a `user_version` newer than it knows ("written by a newer depot", store.rs:274) and `meta.fleet` pins one fleet per directory. If a new binary writes the old file, the old binary can no longer open it. That decides the journal design below: the old file is never written.
- **Config structs use `deny_unknown_fields`** (config.rs:30,51,112,135,217,241,248) and the busfactory config treats unknown keys in `[tools]`, `[control]` and `[depot]` as errors (config/load.rs:107, test at :552). A new key written into an old file stops the old binary. So no step writes new keys into an old file.
- **The repo's own history says 0.4.1 renamed with no aliases** (docs/MIGRATION.md:5: "There are no aliases and no hidden old commands"). The EPIC asks for aliases and a stated window, so this plan goes against that precedent on purpose (decision OQ-3).
- **The Swarm names are a fence.** Docker images, labels, volumes, secrets, the `depot-protocol` header, `/.well-known/depot` and the runner paths are used by deployed fleets, and 0.4.1 already needed a full teardown to rename them. They are classified `keep` until the Swarm decision (RY-17) and are not part of the staged rename.
- **Names outside this repo:** scripts, CI files and instruction files in other repos that call `busfactory depot run` cannot be found by `rg` here. How many there are is UNKNOWN; the flip warning (S3) is what finds them.

## Stages

Each stage can ship alone and be rolled back alone. S0 and S1 are documents.

| Stage | What changes | Test idea (PROPOSED, none run) | Rollback |
|---|---|---|---|
| S0 settle | The name, the windows and the other questions are decided and recorded here (see "Decisions" below). | none (a decision, not code) | nothing changed yet |
| S1 inventory and docs | This folder; a one-page pointer in docs/depot/ that says the product is being renamed. | A drift test: the paths in rename-classification-files.csv equal `rg -il depot` over the tree, and every permalink resolves at its pin. | Revert the docs commit. No behaviour changed. |
| S2 add, old stays primary | The new names answer next to the old ones with no warning and no change to old output: `rigyard` as an argv[0] name of the same binary, `rigyard_*` MCP tools, `RIGYARD_*` variables, `rigyard/config.toml` read first, `[rigyard]` and `tools.rigyard_*` keys, `--rigyard`, `/rigyard`, `rigyard_*` control ops and metrics. MCP dispatch moves from a prefix to a name table. | Parity: for each of the 30 actions `rigyard <a> --help` equals `busfactory depot <a> --help` except the program name; MCP `tools/list` has both name sets and every old name returns the same payload as its new name for the same fixture; with both variables set the new one wins; with only the old one set behaviour is unchanged and silent. | Additive, so nothing user-owned changed: remove the new names in a patch release, or leave them unused. Uninstall is deleting the symlink. |
| S3 flip, new primary | The old names still work but warn, and the docs, help text and doctor fix texts name the new command. `tools/list` shows only new tool names unless `--legacy-tool-names` is given; old names stay callable and their results carry a `deprecated` note. The config and journal importers ship (below). A local counter records each use of an old name. | Stdout and exit codes of the old command are byte-identical to S2 and the warning is one stderr line; a script that parses stdout cannot tell. The old MCP call returns the same result plus the note. The counter increments and makes no network call (run with the network denied). Importer tests are in the config and journal rows below. | One constant selects which name is primary and which warns, so a patch release flips it back. Config and journal were never written, so nothing needs undoing. |
| S4 packages | Crates `busfactory-depot`, `-core` become `rigyard`, `rigyard-core` (path and name, mechanical rename of Rust paths); the workspace `Cargo.toml` and docs follow; the Homebrew template adds the `rigyard` symlink. The runner crate and binary `depot-runner` stay (Swarm). Nothing is published by this plan. | `cargo metadata` names equal the table; `cargo package --list` of each renamed crate is non-empty and has no stray old name; the rendered formula is valid Ruby and installs both `bin/busfactory` and `bin/rigyard`; install.sh and install.ps1 are unchanged (they have no depot word). | Revert the rename PR. The old crate names were never yanked, so every released build still resolves. |
| S5 remove old names | Old CLI word, old tool names, old env variables, old config paths and keys stop answering. Each fails with one line that names the new spelling and the release that removed the old one. | An old name exits with the documented error and the same exit code range as a validation error; a table-driven test walks every row of the classification marked `alias`. | Re-add the aliases from the previous tag (the alias table is data, so the revert is small). People already broken by S5 are the reason S5 waits for the counter (see windows). |

The order matters: S2 before S3 so a user can move before being asked to, and S3 before S5 so the warning has been seen for a whole window.

## Compatibility window per surface (PROPOSED)

Counted in released versions with a floor in days, so no step has to be timed: **a window ends at the later of N minor releases or D days after the first release that carries the S3 flip**. The numbers are the working decision OQ-2 below.

| Surface | Old name keeps working | Warning | How the old input is read | Test idea |
|---|---|---|---|---|
| CLI (`busfactory depot ...`, `--depot`, `--allow depot-*`, `/depot`) | 2 minor releases and 90 days | one stderr line, once per process | same parser, same actions, same exit codes 201 to 212 | Golden outputs of the old command before and after S3 are byte-identical on stdout; stderr has exactly one extra line. |
| MCP (12 + 3 + 1 tool names, capability keys, control ops) | 2 minor releases and 90 days | a `deprecated` field in the result, never text mixed into the payload | dispatch by a table of old and new names | `tools/list` set equality; `tools/call` old versus new returns equal payloads except the field; a client that validates a call against the earlier list still works with `--legacy-tool-names`. A client that keys permission rules on tool names needs a fresh grant for a new name: how each client behaves is UNKNOWN, so the test records it per client instead of assuming. |
| Config (`depot/config.toml`, `fleet-defaults.toml`, `.busfactory/depot-fleet.toml`, `DEPOT_*` that name a path or url, `[depot]`, `tools.depot_*`) | 3 minor releases and 180 days; project files longer because they live in other repos | one line naming the file and the new path | order: flag, new variable, old variable, new file, old file; the old file is read, never written. `rigyard config import` writes a new file next to it and leaves the old one untouched. | Hash the old file before and after every command, including import: unchanged. The imported file parses with the same `deny_unknown_fields` structs. A file with both old and new keys for the same setting is an error that names both lines, not a silent winner. |
| Journal (`journal.sqlite`) | The importer stays at least until the Swarm decision plus 2 minor releases | none (it is an explicit command) | Rigyard has its own journal. `rigyard journal import <copy>` reads a copy of a stopped coordinator's file read-only and fills a separate archive, following [journal-import-map.csv](journal-import-map.csv). It never opens the live file. | Take a fixture journal written by a Depot build at the pin, import it, check the source hash is unchanged, check the Depot build still opens the source, check archive row counts equal settled rows, check live rows are refused with a report, and check that no env value of a request appears in the archive. |

What is **not** carried over from the journal: queued and running work (finish or cancel it on the Depot side first), luggage and parcel blobs, host and roster state, role leases, cache bookkeeping. A trip whose outcome is unknown is listed and never started again, which is the EPIC's own rule for ambiguous dispatch. Details and reasons per table are in the CSV.

**Removal gate for S5.** The local counter from S3 has to read zero old-name uses over the window on the machines I run, the release notes have named the removal one release ahead, and nobody has added a reason to keep the old name to this file. The counter lives in a local file read by `rigyard doctor`; nothing is sent anywhere.

## Packages, install and docs

- **Crates:** `busfactory-depot` to `rigyard`, `busfactory-depot-core` to `rigyard-core` (names are free on crates.io, but the project publishes to its own registry and nothing is published here). `busfactory-depot-runner` stays until the Swarm decision.
- **Binary:** the same `busfactory` binary answers to `rigyard` by looking at argv[0], installed as a symlink. Alternative: a second binary crate, which means a second artefact in every release, formula and install script. If the clash with the Python tool matters (see the name table), the symlink can be named `rigyardctl` without changing anything else.
- **Homebrew:** Formula/busfactory.rb is rendered by the release workflow from packaging/homebrew/busfactory.rb.in and installs only `bin/busfactory`, so the symlink goes into the template. install.sh and install.ps1 have no depot word and need no change for the symlink.
- **Docs:** docs/depot/ moves to docs/rigyard/ at S3 in one commit with the two tests that read it (docs_554.rs). docs/MIGRATION.md gets a new section for this rename and its old sections stay as written.

## Depot admin tools moved from #799 to #865

The 21 admin tool names read on branch `integration/799-mcp` at `ced87fa4802ac92b2b340dc1f2b532276f301d34` (closed PR #818) are listed in the CSV, each with the proposed `rigyard_` spelling. They are not in main, so nobody holds those names, and they need **no alias**: whichever of them Rigyard keeps is named correctly once. Which ones Rigyard needs at all is the CLI and MCP ticket's decision, not this one.

## The repository rename is a separate decision and is not scheduled

Nothing here renames the repository, the project or the organisation. The repository stays `spdrman/busfactory`. If I ever rename it, GitHub redirects the old URLs, but crate `repository` fields, the Formula `homepage` and `url` lines, release asset URLs and the registry config all carry the old address and would need their own plan. That plan does not exist and is not scheduled (decision OQ-6).

## Decisions, recorded here

The questions that were open in the first draft are settled by the same rule as the name: decide, record, say what it gives up. They are the working decisions of the review-panel rule of #852, not the owner's, and they can be revised in this file. The one step that stays with the owner is the repository rename.

| Id | Decision | What it gives up |
|---|---|---|
| OQ-1 | The working name is `rigyard`, picked by the rubric in [name-availability.md](name-availability.md), runners-up `yardrig` and `rigyardctl`. | The word is taken on PyPI and by a GitHub org. A switch costs one rename pass. |
| OQ-2 | Windows as in the table above: 2 minor releases and 90 days for CLI and MCP, 3 and 180 for config, the journal importer until the Swarm decision plus 2 minor releases. | Longer windows keep two spellings alive in code and tests. Shorter ones break scripts nobody can list. |
| OQ-3 | Aliases, as the EPIC asks, even though 0.4.1 shipped with none. The departure is stated in the new MIGRATION.md section. | An alias table to carry and test until S5. |
| OQ-4 | One binary that answers to `rigyard` by argv[0], installed as a symlink, or as a copy on a system that does not allow symlinks (install.ps1). | A copy on such a system doubles the file size there. A second binary crate would have cost a second artefact in every release. |
| OQ-5 | Every one of the 21 admin tool names gets the spelling `rigyard_<suffix>` in the CSV. A tool that only exists to run Swarm hosts (guard update, yard maintain, lab host, bus check-in, check-out and role, cache drop and status, state move, failover, backup drill, restore and status, disk probe, tune, config set, reload, restart) is not carried to Rigyard by default. audit, report and probe are the candidates. RY-13 (#865) may add or drop a tool by adding a line with its reason. | Somebody who wants a Swarm admin tool in Rigyard has to argue for it in RY-13. |
| OQ-6 | The repository rename stays a separate step that stays with the owner and is not scheduled. This plan lists what it would touch (crate `repository` fields, the Formula `homepage` and `url` lines, release asset URLs, the registry config) and does nothing about them. | The old address stays everywhere until the owner acts. |
| OQ-7 | A renamed tool is assumed to need a fresh permission grant in a client that keys rules on tool names. S2 keeps the old names primary, so no grant breaks before S3, and the S3 release notes list the exact names to grant. The test drives a scripted client over the stdio protocol and records what it sees; no real client session is claimed. | Behaviour of any particular client stays UNPROVEN, as for the sessions in RY-13. |
| OQ-8 | Trademark status is not a gate for a working name. No package or domain is published or bought under it in this EPIC. The searches stay "not re-checked" (the offices' tools gave no result list to a plain GET). | A conflicting mark would force a later rename. |
| OQ-9 | The number of scripts and instruction files outside this repository that call `busfactory depot` is not countable from here. The S3 warning and the local counter find them, and the counter is the removal gate for S5. S5 is a plan step this ticket does not schedule. | Callers outside this repository stay unknown until S3 has run for a while. |

Added by these decisions: `rigyard doctor` reports a different binary named `rigyard` earlier on PATH, with a test idea of its own: put a stub `rigyard` that answers `--version` with another product name earlier on PATH and expect the warning, then a PATH without it and expect none.

## Dependencies

RY-01 (#853) is not finished, so its map of reusable components was not available. The classification here comes from `rg` and the code at the pin and has to be compared with that map once it lands: a component RY-01 drops could move a row from `rename` to nothing. The new journal's file name and schema are RY-04's, the CLI and MCP surface is RY-13's, and the Swarm decision is RY-17's, which this plan feeds.
