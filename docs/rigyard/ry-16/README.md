# RY-16: Rigyard naming and migration

Ref #868, part of #852. Documents only: nothing is renamed, built or tested by this change, so there is no depot job id. The lookups were plain read-only `curl` calls and the cross-check below ran as a script that reads files.

| File | What it is |
|---|---|
| [name-availability.md](name-availability.md) | Dated, sourced table for `rigyard`, `rigyard-cli`, `rigyardd` and three fallbacks, then the rubric with its scores, the working name `rigyard` and two runners-up. Transcripts in [lookups/](lookups/). |
| [rename-classification.csv](rename-classification.csv) | 87 named surfaces (CLI, MCP, config, env, journal, wire, packages, Docker, docs), each with a permalink at the pin, a class (keep, alias, rename), a proposed new name and a stage. |
| [rename-classification-files.csv](rename-classification-files.csv) | All 551 files that carry the word depot in content or path, with a class and a reason. |
| [journal-import-map.csv](journal-import-map.csv) | What an import of the Depot journal carries, per table, and what it leaves behind. |
| [migration-plan.md](migration-plan.md) | Stages S0 to S5 with a test idea and a rollback each, windows per surface, and the open questions. |

## Acceptance

| Line | Status | Evidence |
|---|---|---|
| Name availability table dated and sourced per row, the rubric with its scores, the working name with two runners-up | PASS | Table and transcripts dated 2026-12-29 UTC. Rubric, scores and decision rule in name-availability.md: working name `rigyard` (8), kept by the ten-seat panel of #852 (7 of 10) and not chosen by the owner, with runners-up `yardrig` (8) and `rigyardctl` (8) after a tie that keeps the name in use; five conditions and the open disagreement are recorded there and at OQ-1. Trademarks, `.io` and Homebrew taps say "not re-checked" and hold nothing up. |
| Staged plan with a compatibility window for CLI, MCP, config and journal, each with a test idea | PASS | migration-plan.md, "Stages" and "Compatibility window per surface". The test ideas are PROPOSED: none was written or run. |
| A rollback plan per stage | PASS | The last column of the "Stages" table. |
| Repository rename listed as a separate step that stays with the owner, not scheduled | PASS | migration-plan.md, "The repository rename is a separate decision and is not scheduled" and decision OQ-6. |

All four lines are about the documents, so PASS means the document says what the line asks for. It does not mean the plan has been exercised. The PR uses Ref and not Closes because RY-01 (#853) has not landed: the classification comes from `rg` and the code at the pin, and has not been compared with its map.

## How the lists were made

```
git ls-files -z | xargs -0 rg -c -i -I --with-filename depot   # content hits per file
git ls-files | rg -i depot                                        # path hits
rg -o --no-filename '\bDEPOT_[A-Z0-9_]+' | sort -u               # variable names
```

Cross-check run on the Mac by a script that only reads files: every path in rename-classification-files.csv is tracked at the pin, every tracked file that carries the word is in it, and every permalink in rename-classification.csv names a tracked file and a line inside it (0 missing, 0 extra, 0 bad). That checks the lists against the tree. It does not check that a class is the right one.

## Decided here, and what is still not known

The window numbers, aliases, symlink, admin tools, permission rules, trademarks and the outside callers are decided in "Decisions" at the end of the plan, each with what it gives up. Still not known, because nothing here can read it: trademark status, `.io` and Homebrew taps, how a particular MCP client treats a renamed tool, and how many scripts outside this repository call `busfactory depot`.
