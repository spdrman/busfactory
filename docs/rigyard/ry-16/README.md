# RY-16: Rigyard naming and migration

Ref #868, part of #852. Documents only: nothing is renamed, built or tested by this change, so there is no depot job id. The lookups were plain read-only `curl` calls and the cross-check below ran as a script that reads files.

| File | What it is |
|---|---|
| [name-availability.md](name-availability.md) | Dated, sourced table for `rigyard`, `rigyard-cli`, `rigyardd` and three fallbacks. Transcripts in [lookups/](lookups/). |
| [rename-classification.csv](rename-classification.csv) | 87 named surfaces (CLI, MCP, config, env, journal, wire, packages, Docker, docs), each with a permalink at the pin, a class (keep, alias, rename), a proposed new name and a stage. |
| [rename-classification-files.csv](rename-classification-files.csv) | All 551 files that carry the word depot in content or path, with a class and a reason. |
| [journal-import-map.csv](journal-import-map.csv) | What an import of the Depot journal carries, per table, and what it leaves behind. |
| [migration-plan.md](migration-plan.md) | Stages S0 to S5 with a test idea and a rollback each, windows per surface, and the open questions. |

## Acceptance

| Line | Status | Evidence |
|---|---|---|
| Name availability table, dated and sourced, owner decision recorded or marked open | PASS | Table and transcripts dated 2026-12-29 UTC. The decision is recorded as open question OQ-1. Trademarks and `.io` stay UNKNOWN and are marked so in the table. |
| Staged plan with a compatibility window for CLI, MCP, config and journal, each with a test idea | PASS | migration-plan.md, "Stages" and "Compatibility window per surface". The test ideas are PROPOSED: none was written or run. |
| A rollback plan per stage | PASS | The last column of the "Stages" table. |
| Repository rename listed as a separate decision, not scheduled | PASS | migration-plan.md, "The repository rename is a separate decision and is not scheduled" and OQ-6. |

All four lines are about the documents, so PASS means the document says what the line asks for. It does not mean the plan has been exercised. The PR uses Ref and not Closes because RY-01 (#853) has not landed: the classification comes from `rg` and the code at the pin, and has not been compared with its map.

## How the lists were made

```
git ls-files -z | xargs -0 rg -c -i -I --with-filename depot   # content hits per file
git ls-files | rg -i depot                                        # path hits
rg -o --no-filename '\bDEPOT_[A-Z0-9_]+' | sort -u               # variable names
```

Cross-check run on the Mac by a script that only reads files: every path in rename-classification-files.csv is tracked at the pin, every tracked file that carries the word is in it, and every permalink in rename-classification.csv names a tracked file and a line inside it (0 missing, 0 extra, 0 bad). That checks the lists against the tree. It does not check that a class is the right one.

## Left UNKNOWN

The name decision, the window numbers, trademark status, `.io` and Homebrew taps, how each MCP client treats permission rules after a rename, and how many scripts outside this repository call `busfactory depot`. They are the open questions at the end of the plan.
