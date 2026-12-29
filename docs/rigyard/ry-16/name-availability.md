# RY-16: name availability for Rigyard

Lookups run 2026-12-29 about 05:09 UTC (2026-12-28 evening local), read-only, from a plain `curl` with a generic user agent. No account was made, nothing was bought or reserved, and nothing about my repos or machines was sent: each request carries only the name being looked up. The raw answers are in [lookups/](lookups/). A 404 from a registry means "not found at that moment". It does not mean the name is mine to take, and I did not try to take it.

Evidence kinds: **TESTED** here means I ran the lookup and kept the transcript (no depot job: a lookup builds and tests nothing). Everything about what the collisions mean for me is **PROPOSED**. Trademarks are **UNKNOWN**.

## Table

| Name | Place | Result | Evidence | Note |
|---|---|---|---|---|
| rigyard | crates.io | free: API 404 "crate does not exist", sparse index 404, search total 0 | [api](lookups/crates-io-api-rigyard.txt), [index](lookups/crates-io-sparse-index-rigyard.txt), [search](lookups/crates-io-search-rigyard.txt) | The 2026-12-26 note said the API could not be queried. It answered today, so that gap is closed. |
| rigyard | npm | free: registry 404, text search 0 results, scope search 0 results | [pkg](lookups/npm-rigyard.txt), [search](lookups/npm-search-rigyard.txt), [scope](lookups/npm-scope-rigyard.txt) | An empty scope search does not prove the `@rigyard` scope is unowned. |
| rigyard | PyPI | **taken**: project by author zz990099, version 1.7.2, 15 releases, first upload 2026-09-25, last 2026-12-22, MIT | [json](lookups/pypi-rigyard.txt), [summary](lookups/pypi-rigyard-summary.txt) | "A configuration-driven CLI for containerized development workflows": builds images, runs builds and tests in containers, and its description says the command is `rigyard`. Same word, near purpose, and the same command name on a PATH. |
| rigyard | Homebrew | free: formula 404, cask 404 | [formula](lookups/homebrew-formula-rigyard.txt), [cask](lookups/homebrew-cask-rigyard.txt) | Core and cask APIs only. Third-party taps are not searchable this way: not re-checked, holds nothing up. |
| rigyard | GitHub account or org | **taken**: organization `rigyard`, created 2026-11-04, a bio about rigs for coding sessions (quoted in the transcript), one public repo `rigyard/rig` (TypeScript, created 2026-11-27, last push 2026-12-28) | [account](lookups/github-account-rigyard.txt), [repos](lookups/github-code-owner-rigyard-repos.txt) | Same space (rigs for coding sessions) and active. A `rigyard` org is not available to me; the repo owner of this project stays as it is. |
| rigyard | GitHub repo names | 5 repos with the word in the name: zz990099/Rigyard (the PyPI project, Python), rigyard/rig, richibinte26/rigyard-server and rigyard-client (JavaScript, created 2026-12-12), yangatekane/the-rigyard-engineering (HTML, 2022) | [summary](lookups/github-repo-search-rigyard-summary.txt), [raw](lookups/github-repo-search-rigyard.txt) | Repo names are not exclusive, so these are collisions in search results and in people's heads, not blocks. |
| rigyard-cli | crates.io, npm, PyPI, Homebrew | free (all 404) | [crates](lookups/crates-io-api-rigyard-cli.txt), [npm](lookups/npm-rigyard-cli.txt), [pypi](lookups/pypi-rigyard-cli.txt), [brew](lookups/homebrew-formula-rigyard-cli.txt) | |
| rigyard-cli | GitHub | no account of that name; repo-name search total 1 (richibinte26/rigyard-client) | [account](lookups/github-account-rigyard-cli.txt), [search](lookups/github-repo-search-rigyard-cli.txt) | |
| rigyardd | crates.io, npm, PyPI, Homebrew | free (all 404) | [crates](lookups/crates-io-api-rigyardd.txt), [npm](lookups/npm-rigyardd.txt), [pypi](lookups/pypi-rigyardd.txt), [brew](lookups/homebrew-formula-rigyardd.txt) | |
| rigyardd | GitHub | no account, repo-name search total 0 | [account](lookups/github-account-rigyardd.txt), [search](lookups/github-repo-search-rigyardd.txt) | |
| rigyard.com, rigyard.net | domain | **registered**: both created 2011-04-12, expire 2027-04-12, status "client transfer prohibited", both resolve to 69.16.232.146 | [domains](lookups/domains.txt) | Registered long before this project. |
| rigyard.app | domain | **registered**: status active, expires 2027-10-12, resolves to two Cloudflare addresses | [domains](lookups/domains.txt) | |
| rigyard.dev, rigyard.org, rigyard.ai | domain | registry RDAP answered 404 (not found) | [domains](lookups/domains.txt) | Probably unregistered. A registry 404 is not a reservation check, so this row holds nothing up. |
| rigyard.io | domain | undetermined: no RDAP service answered, DNS gave no address | [domains](lookups/domains.txt) | No address does not mean unregistered. Not re-checked by any other means; holds nothing up. |
| rigyard (mark) | USPTO, WIPO, EUIPO, CIPO | not re-checked (UNKNOWN), holds nothing up | [trademarks](lookups/trademarks.txt) | These search tools are script-driven pages and gave no result list to a plain GET (EUIPO reset the connection). Someone has to search them by hand. |

## Fallback names

Only needed if the collisions above matter more than keeping the word. I checked the same five places for each (crates.io, npm, PyPI, Homebrew formula, GitHub account) plus a GitHub repo-name search: [fallback-names](lookups/fallback-names.txt).

| Name | Result |
|---|---|
| rigyardctl | free in all five, repo-name search 0 |
| rigyard-sched | free in all five, repo-name search 0 |
| yardrig | free in all five, repo-name search 0 |

Domains and trademarks were not checked for these.

## Rubric, scores and the working name

**The working name is `rigyard`. The ten-seat review panel of #852 kept it, 7 seats of 10, with `yardrig` and `rigyardctl` as runners-up ([panel record](https://github.com/spdrman/busfactory/issues/868#issuecomment-8175572800)). The owner did not choose it. It is a working name for my own machines: not a reservation, not a rename, and nothing is published or bought under it.**

How the table below came about: my first scoring of this table was done by one person, from the transcripts above, and **no ten-seat session scored it**. It gave yardrig 9, rigyard 8, rigyardctl 8, rigyard-sched 6. The panel then went through the lookups again with the same anchors and equal weights, and the table below is its re-score.

| Criterion | 3 | 2 | 1 | 0 |
|---|---|---|---|---|
| C1 registries I would publish to (the project's own registry, crates.io, Homebrew, plus npm or PyPI if a wrapper ever ships there) | free on all | taken on one I am unlikely to use | taken on one I would use | taken on several |
| C2 same-field collisions (tools for coding sessions, builds and tests, schedulers) | nothing found | only names that share a letter run | an exact-name project in the same field, or a name that contains one | an exact-name project in the same field that would also clash on a command line or an organisation name |
| C3 how much CLI, MCP, config and doc naming the name forces me to change | nothing beyond the rename itself, derived names are valid identifiers | the command word differs from the product word | every name in the EPIC, the sub-issues and this plan changes, or derived names need a second spelling | both |
| C4 how it reads next to Offrig and Wave Factory | one short word of the same kind, distinct | readable but easy to mix up with one of them | long or internal sounding | clashes |

**Decision rule (equal weights, written before any total was known):** the highest total is the working name, unless its lead over the name already used in the EPIC is less than 2. The rule exists because one anchor step is within what a scorer can tell apart by judgment, and a switch touches the EPIC, the sub-issues and the open pull requests that already carry the name. Ties and one-point leads keep the name in use.

| Name | C1 | C2 | C3 | C4 | Total | Why |
|---|---|---|---|---|---|---|
| rigyard | 2 | 0 | 3 | 3 | **8** | C1: free on crates.io, npm and Homebrew, taken on PyPI where I do not publish. C2: the PyPI project is an exact match, runs builds and tests in containers and answers to the command `rigyard`; the active GitHub org `rigyard` is in the same space. C3: the name is already in every planning text, and `rigyard_*`, `RIGYARD_*` and `rigyard/` are valid identifiers. C4: rig plus yard, a yard where rigs are scheduled, short like Offrig. |
| yardrig | 3 | 2 | 1 | 2 | **8** | C1: free in the five places. C2 moved from 3 to 2 in the panel's pass: yardrig is `rigyard` with the two halves swapped, and the PyPI CLI and the GitHub org are in my field, so it fits "only names that share a letter run" better than "nothing found" (four of ten seats would have left it at 3). C3: every name in the EPIC, the sub-issues and this plan would change. C4: reads as a rig in a yard, ends in "rig" like Offrig and is easy to mix up with it. |
| rigyardctl | 3 | 1 | 2 | 2 | **8** | C1: free. C2: contains `rigyard`, so it reads as a tool of the org and project it collides with. C3: the command differs from the product word. C4: long for a command and sounds like an admin tool. |
| rigyard-sched | 3 | 1 | 1 | 1 | **6** | C1: free. C2: contains `rigyard`. C3: hyphen and underscore forms both appear (`rigyard_sched_submit`). C4: long, sounds internal. |

**Result:** rigyard, yardrig and rigyardctl tie at 8, and a tie keeps the name in use, so the working name stays **`rigyard`**. The runners-up are **`yardrig`** and **`rigyardctl`**.

**What this gives up:**
- The word is not mine on PyPI or as a GitHub org and never will be. Anyone searching for it finds two other projects in the same field first. If I ever want a public launch under one name everywhere, I pay for a rename then, and it costs more than the replacements it costs today.
- A person who has the Python `rigyard` installed can get the wrong binary on PATH. The plan answers that with a required test (condition 3 below) and a prepared fallback (condition 4).
- Domains and trademarks were not re-checked. `rigyard.com`, `.net` and `.app` are registered by somebody else, which matters only if I ever want a site.
- **The double weight on C2 was not applied.** Counting same-field collisions twice was suggested after the totals were known, and nothing in the rubric asked for it beforehand, so using it now would be picking the weight to get a result. For the record, it would give yardrig 10 to 8 on the panel's scores (12 to 8 on my first scores), which is a switch.

## Conditions that come with the working name

1. **Re-decide once more at the S2 gate**, before the first release that carries the name. The lookups are rerun then (they are cheap) with the same rubric and rule. After S2 the name only moves for a hard reason: a legal notice, or the PATH clash showing up in practice.
2. **Nothing is published under `rigyard` on PyPI or npm**: no wrapper, no placeholder. Docs never say `pip install` or `uvx` anywhere near the word. The PyPI project is somebody else's code under my product's name.
3. **The `rigyard doctor` check for another `rigyard` earlier on PATH is a required test of S2**, not an idea.
4. **If that check ever fires on a machine I run, or the Python tool is installed where this one runs, the command word becomes `rigyardctl`** (a symlink name, nothing else changes) before S2 ships, not after.
5. **Using the word as the public name of a release needs the trademark searches done by hand first**, since the Python CLI has used the word in this field since 2026-09-25 (its first PyPI upload).

## Alternatives that were weighed

1. **Switch to `yardrig` now.** Free in all five places, no clash on a PATH. It costs the counts below, while 18 tickets are in flight. Three seats wanted it (the security reviewer, the trademark-minded seat and the skeptic about irreversible costs): today is the cheapest day there will ever be, and C2 at 0 is the worst anchor on the sheet. The majority said no because `yardrig` is a weaker word (it ends like Offrig, it is the taken name backwards, and its domains and marks were never looked up), so I would risk paying for two renames instead of none.
2. **Keep `rigyard` as the product word and ship the command as `rigyardctl` from the start.** It removes the PATH clash on day one and keeps every issue text as it is. Rejected for now because the command would differ from the product word in every doc line and example, it reads like an admin tool, and it still contains the taken name. It stays the prepared fallback of condition 4.

## What a switch would cost

Counted with `gh` and `rg` (case-insensitive, read only) when the panel met:

| Where | Mentions |
|---|---|
| EPIC #852, title and body | 26 |
| The 18 children #853 to #870, bodies plus the titles of #865 and #868 | 108 |
| #799, #882 and the comments on #852 | 6 |
| PR #880 and #881, titles and bodies | 6 |
| PR #880 files: 39 files, all under `docs/rigyard/ry-16/` | 491 |
| PR #881 files: 9 paths under `docs/rigyard/`, 8 with the word inside | 100 |
| PR #884 | 0 |
| main at `a773aaf` | 0 |

That is 737 mentions today: 146 in tracker text and 591 in 48 files under `docs/rigyard/`, all prose and CSV, no code, nothing released. Branches without a PR were not counted.

After the first release that carries the name (stage S2 of the plan) the same switch is a different animal: 30 CLI actions, 16 MCP tool names plus 3 control ops (and whichever of the 21 admin names get kept), 71 environment variables, the config folder with its table and keys, 2 crates, the formula symlink and the docs folder, and on top of that a second alias window (2 minor releases and 90 days for CLI and MCP, 3 and 180 for config) with three spellings alive in code and tests, plus fresh permission grants for every renamed MCP tool.

## Disagreement that was not settled

The skeptic's point: C3 already charges a challenger for the renames (yardrig scores 1 there), so the margin of 2 counts the same cost twice. Without the margin the first scores give yardrig by 1 and the panel's give a tie, which keeps the name in use anyway, so the outcome hangs on one judgment call (yardrig's C2). That is thin, and it is the reason for the second look at the S2 gate (condition 1) instead of calling the name final.

## Re-checking

The same lookups rerun with the commands in each transcript. They are cheap, and they have to be run again right before any public name is used, because a free name today can be gone next week (the GitHub org above is under two months old). A row that cannot be refreshed says "not re-checked" and holds nothing up.
