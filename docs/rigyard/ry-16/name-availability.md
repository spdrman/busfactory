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

**The working name is `rigyard`. It was chosen by the review-panel rule of #852 from the rubric below, not by the owner, and it is not a reservation and not a rename.** The scoring was done in this ticket by its worker from the transcripts above; a re-score by the panel replaces it. Nothing waits for anybody.

The anchors and the decision rule were written down before the scores were added up.

| Criterion | 3 | 2 | 1 | 0 |
|---|---|---|---|---|
| C1 registries I would publish to (the project's own registry, crates.io, Homebrew, plus npm or PyPI if a wrapper ever ships there) | free on all | taken on one I am unlikely to use | taken on one I would use | taken on several |
| C2 same-field collisions (tools for coding sessions, builds and tests, schedulers) | nothing found | only names that share a letter run | an exact-name project in the same field, or a name that contains one | an exact-name project in the same field that would also clash on a command line or an organisation name |
| C3 how much CLI, MCP, config and doc naming the name forces me to change | nothing beyond the rename itself, derived names are valid identifiers | the command word differs from the product word | every name in the EPIC, the sub-issues and this plan changes, or derived names need a second spelling | both |
| C4 how it reads next to Offrig and Wave Factory | one short word of the same kind, distinct | readable but easy to mix up with one of them | long or internal sounding | clashes |

**Decision rule:** the highest total is the working name, unless the margin over the name already used in the EPIC is less than 2. One anchor step on a criterion is within what a single scorer can tell apart by judgment, so a lead of one point does not justify moving the EPIC, 18 issue texts and the open pull requests that already carry the name. Ties and one-point margins keep the name in use.

| Name | C1 | C2 | C3 | C4 | Total | Why |
|---|---|---|---|---|---|---|
| rigyard | 2 | 0 | 3 | 3 | **8** | C1: free on crates.io, npm and Homebrew, taken on PyPI where I do not publish. C2: the PyPI project is an exact match, runs builds and tests in containers and answers to the command `rigyard`; the active GitHub org `rigyard` is in the same space. C3: the name is already in every planning text, `rigyard_*`, `RIGYARD_*` and `rigyard/` are valid identifiers. C4: rig plus yard, a yard where rigs are scheduled, short like Offrig. |
| yardrig | 3 | 3 | 1 | 2 | **9** | C1 and C2: free in the five places and no repo of that name. C3: every name in the EPIC, the sub-issues and this plan would change. C4: reads as a rig in a yard, ends in "rig" like Offrig and is easy to mix up with it. |
| rigyardctl | 3 | 1 | 2 | 2 | **8** | C1: free. C2: contains `rigyard`, so it reads as a tool of the org and project it collides with. C3: the command differs from the product word. C4: long for a command and sounds like an admin tool. |
| rigyard-sched | 3 | 1 | 1 | 1 | **6** | C1: free. C2: contains `rigyard`. C3: hyphen and underscore forms both appear (`rigyard_sched_submit`). C4: long, sounds internal. |

**Result:** yardrig leads by one point, which is under the margin, so the working name stays **`rigyard`**. The runners-up are **`yardrig`** (highest raw score) and **`rigyardctl`** (the fallback for the command word only, see below). The scores are mine and a different scorer could move a point either way; the plan is written so that the name is data (see "How the working name is used" in the plan), and a switch costs one search-and-replace pass over the files in this folder plus the rename passes of the other tickets.

**What this gives up:**
- `rigyard` is not free: the PyPI project and the active org share the word. If I ever publish a Python wrapper or want the GitHub org, the word is not available.
- A person who has the Python `rigyard` installed can get the wrong binary on PATH. The plan answers that in the tool, not the name: `rigyard doctor` reports another `rigyard` earlier on PATH (a test idea in the plan). Only if that proves not enough does the command word move to the runner-up `rigyardctl` (a symlink name, no other change).
- Domains and trademarks were not re-checked. `rigyard.com`, `.net` and `.app` are registered by somebody else, which matters only if I ever want a site, and nothing here buys or publishes a name.
- If the panel scores C2 as double weight, `yardrig` wins by four points, and the cost is the rename pass above.

## Re-checking

The same lookups rerun with the commands in each transcript. They are cheap, and they have to be run again right before any public name is used, because a free name today can be gone next week (the GitHub org above is under two months old). A row that cannot be refreshed says "not re-checked" and holds nothing up.
