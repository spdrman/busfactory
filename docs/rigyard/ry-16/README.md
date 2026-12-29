# RY-16: Rigyard naming and migration

Closes #868, part of #852. Documents only: nothing is renamed, built or tested by this change, so there is no depot job id. The lookups were plain read-only `curl` calls and the cross-check below ran as a script that reads files.

| File | What it is |
|---|---|
| [name-availability.md](name-availability.md) | Dated, sourced table for `rigyard`, `rigyard-cli`, `rigyardd` and three fallbacks, then the rubric with its scores, the working name `rigyard` and two runners-up. Transcripts in [lookups/](lookups/). |
| [rename-classification.csv](rename-classification.csv) | 87 named surfaces (CLI, MCP, config, env, journal, wire, packages, Docker, docs: 36 alias, 20 rename, 31 keep), each with a permalink at the pin, a class (keep, alias, rename), a proposed new name and a stage. |
| [rename-classification-files.csv](rename-classification-files.csv) | All 551 files that carry the word depot in content or path (422 rename, 28 alias, 101 keep), with a class and a reason. |
| [journal-import-map.csv](journal-import-map.csv) | What an import of the Depot journal carries, per table, and what it leaves behind. |
| [migration-plan.md](migration-plan.md) | Stages S0 to S5 with a test idea and a rollback each, windows per surface, and the open questions. |

## Acceptance

| Line | Status | Evidence |
|---|---|---|
| Name availability table dated and sourced per row, the rubric with its scores, the working name with two runners-up | PASS | Table and transcripts dated 2026-12-29 UTC. Rubric, scores and decision rule in name-availability.md: working name `rigyard` (8), kept by the ten-seat panel of #852 (7 of 10) and not chosen by the owner, with runners-up `yardrig` (8) and `rigyardctl` (8) after a tie that keeps the name in use; five conditions and the open disagreement are recorded there and at OQ-1. Trademarks, `.io` and Homebrew taps say "not re-checked" and hold nothing up. |
| Staged plan with a compatibility window for CLI, MCP, config and journal, each with a test idea | PASS | migration-plan.md, "Stages" and "Compatibility window per surface". The test ideas are PROPOSED: none was written or run. |
| A rollback plan per stage | PASS | The last column of the "Stages" table. |
| Repository rename listed as a separate step that stays with the owner, not scheduled | PASS | migration-plan.md, "The repository rename is a separate decision and is not scheduled" and decision OQ-6. |

All four lines are about the documents, so PASS means the document says what the line asks for. It does not mean the plan has been exercised. The classification has now been compared with RY-01's map (next section), and every line is still PASS, so the PR says Closes. RY-01's PR #883 is a draft and not merged, and its classes are PROPOSED; I read it from its branch.

## Comparison with RY-01's map

Read from branch `ry-01-depot-inventory` at `89d54d5c` (draft PR #883): `docs/rigyard/ry-01/map.csv`, 1108 public items of the three Depot crates, class reuse 147, adapt 616, retire 345 (304 flagged RY-17). Compared by a script that reads both CSVs, per file and per item.

**What one has and the other lacks**
- All 90 files the map covers are in my file list (0 missing in mine).
- 7 files in my list have no public item in the map: `coordinator/budget.rs`, `drain.rs`, `fleet_watch.rs`, `fleet.rs`, `gc.rs`, `seats.rs` and the runner's `main.rs`. They have the word but nothing public to classify.
- 454 of my 551 files are outside the three crates' `src` (tests, other crates, docs, tools, docker). The map has nothing for them, and nothing for env variables, config files, wire strings, flags or tool names: it lists public Rust items only. Those rows stand on `rg` and the source at the pin.
- The map has 46 items with Depot in the name (34 adapt, 3 reuse, 9 retire). I listed them as one row ("rust paths"); the 9 retire ones are Swarm-only methods of `config.rs` and need no rename.

**Class disagreements that affect a rename, and what I changed**
- 26 source files have only retire items. I had them as rename; they are now keep (they stay in the old crate until the Swarm decision). 11 files are mixed: only their reuse and adapt items move. Notes say which.
- S4 said the crates are renamed in place. The map retires 345 of 1108 items, so the plan now builds the new crates from the 763 reuse and adapt items and leaves the retire items in the old crates (S4 row, packages section, the crate rows of the CSV, a map-driven test idea).
- Admin tools: I had a default list from the names alone. By the code behind them, 11 are carried (audit, backup drill, restore, status, config set, failover, reload, report, restart, state move, tune) and 10 are not (bus check-in, check-out and role, cache drop and status, disk probe, guard update, lab host, probe, yard maintain). Probe was on my carry list and is retired by the map; tune, state move and the backup tools were on my not-carried list and are adapt. OQ-5 and the 21 tool rows are fixed.
- `fleet-defaults.toml` and `.busfactory/depot-fleet.toml`: I had alias rows. The map retires `FleetDefaults` and its layering (16 of 17 items, RY-17), so they are keep until the Swarm decision.
- Config tables: the map adapts `limits`, `profiles` and `client`, and retires `fleet`, `cleanup`, `cache`, `buses`, `images` and `disk_groups`. The config rows say so.

**Where they agree:** the Swarm names (`swarm.rs`, 18 retire, all RY-17) stay as keep; the journal tables the map retires (the cache tables, 17 items in `store.rs`) are the ones my import map does not carry; `audit.rs` is reuse and its table is imported.

**Still not known:** the map's own classes are PROPOSED, so a row of mine that now follows it is only as good as it. `disk_probe.rs` is retire but not flagged RY-17, so the plan treats it as keep until someone says otherwise. Whether the retire items inside a mixed file such as `config.rs` can be cut out cleanly is not checked; that needs a compile.

## How the lists were made

```
git ls-files -z | xargs -0 rg -c -i -I --with-filename depot   # content hits per file
git ls-files | rg -i depot                                        # path hits
rg -o --no-filename '\bDEPOT_[A-Z0-9_]+' | sort -u               # variable names
```

Cross-check run on the Mac by a script that only reads files: every path in rename-classification-files.csv is tracked at the pin, every tracked file that carries the word is in it, and every permalink in rename-classification.csv names a tracked file and a line inside it (0 missing, 0 extra, 0 bad). That checks the lists against the tree. It does not check that a class is the right one.

## Decided here, and what is still not known

The window numbers, aliases, symlink, admin tools, permission rules, trademarks and the outside callers are decided in "Decisions" at the end of the plan, each with what it gives up. Still not known, because nothing here can read it: trademark status, `.io` and Homebrew taps, how a particular MCP client treats a renamed tool, and how many scripts outside this repository call `busfactory depot`.
