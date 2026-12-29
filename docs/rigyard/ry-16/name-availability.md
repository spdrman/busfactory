# RY-16: name availability for Rigyard

Lookups run 2026-12-29 about 05:09 UTC (2026-12-28 evening local), read-only, from a plain `curl` with a generic user agent. No account was made, nothing was bought or reserved, and nothing about my repos or machines was sent: each request carries only the name being looked up. The raw answers are in [lookups/](lookups/). A 404 from a registry means "not found at that moment". It does not mean the name is mine to take, and I did not try to take it.

Evidence kinds: **TESTED** here means I ran the lookup and kept the transcript (no depot job: a lookup builds and tests nothing). Everything about what the collisions mean for me is **PROPOSED**. Trademarks are **UNKNOWN**.

## Table

| Name | Place | Result | Evidence | Note |
|---|---|---|---|---|
| rigyard | crates.io | free: API 404 "crate does not exist", sparse index 404, search total 0 | [api](lookups/crates-io-api-rigyard.txt), [index](lookups/crates-io-sparse-index-rigyard.txt), [search](lookups/crates-io-search-rigyard.txt) | The 2026-12-26 note said the API could not be queried. It answered today, so that gap is closed. |
| rigyard | npm | free: registry 404, text search 0 results, scope search 0 results | [pkg](lookups/npm-rigyard.txt), [search](lookups/npm-search-rigyard.txt), [scope](lookups/npm-scope-rigyard.txt) | An empty scope search does not prove the `@rigyard` scope is unowned. |
| rigyard | PyPI | **taken**: project by author zz990099, version 1.7.2, 15 releases, first upload 2026-09-25, last 2026-12-22, MIT | [json](lookups/pypi-rigyard.txt), [summary](lookups/pypi-rigyard-summary.txt) | "A configuration-driven CLI for containerized development workflows": builds images, runs builds and tests in containers, and its description says the command is `rigyard`. Same word, near purpose, and the same command name on a PATH. |
| rigyard | Homebrew | free: formula 404, cask 404 | [formula](lookups/homebrew-formula-rigyard.txt), [cask](lookups/homebrew-cask-rigyard.txt) | Core and cask APIs only. Third-party taps are not searchable this way (UNKNOWN). |
| rigyard | GitHub account or org | **taken**: organization `rigyard`, created 2026-11-04, a bio about rigs for coding sessions (quoted in the transcript), one public repo `rigyard/rig` (TypeScript, created 2026-11-27, last push 2026-12-28) | [account](lookups/github-account-rigyard.txt), [repos](lookups/github-code-owner-rigyard-repos.txt) | Same space (rigs for coding sessions) and active. A `rigyard` org is not available to me; the repo owner of this project stays as it is. |
| rigyard | GitHub repo names | 5 repos with the word in the name: zz990099/Rigyard (the PyPI project, Python), rigyard/rig, richibinte26/rigyard-server and rigyard-client (JavaScript, created 2026-12-12), yangatekane/the-rigyard-engineering (HTML, 2022) | [summary](lookups/github-repo-search-rigyard-summary.txt), [raw](lookups/github-repo-search-rigyard.txt) | Repo names are not exclusive, so these are collisions in search results and in people's heads, not blocks. |
| rigyard-cli | crates.io, npm, PyPI, Homebrew | free (all 404) | [crates](lookups/crates-io-api-rigyard-cli.txt), [npm](lookups/npm-rigyard-cli.txt), [pypi](lookups/pypi-rigyard-cli.txt), [brew](lookups/homebrew-formula-rigyard-cli.txt) | |
| rigyard-cli | GitHub | no account of that name; repo-name search total 1 (richibinte26/rigyard-client) | [account](lookups/github-account-rigyard-cli.txt), [search](lookups/github-repo-search-rigyard-cli.txt) | |
| rigyardd | crates.io, npm, PyPI, Homebrew | free (all 404) | [crates](lookups/crates-io-api-rigyardd.txt), [npm](lookups/npm-rigyardd.txt), [pypi](lookups/pypi-rigyardd.txt), [brew](lookups/homebrew-formula-rigyardd.txt) | |
| rigyardd | GitHub | no account, repo-name search total 0 | [account](lookups/github-account-rigyardd.txt), [search](lookups/github-repo-search-rigyardd.txt) | |
| rigyard.com, rigyard.net | domain | **registered**: both created 2011-04-12, expire 2027-04-12, status "client transfer prohibited", both resolve to 69.16.232.146 | [domains](lookups/domains.txt) | Registered long before this project. |
| rigyard.app | domain | **registered**: status active, expires 2027-10-12, resolves to two Cloudflare addresses | [domains](lookups/domains.txt) | |
| rigyard.dev, rigyard.org, rigyard.ai | domain | registry RDAP answered 404 (not found) | [domains](lookups/domains.txt) | Probably unregistered. A registry 404 is not a reservation check (UNKNOWN). |
| rigyard.io | domain | undetermined: no RDAP service answered, DNS gave no address | [domains](lookups/domains.txt) | No address does not mean unregistered (UNKNOWN). |
| rigyard (mark) | USPTO, WIPO, EUIPO, CIPO | UNKNOWN | [trademarks](lookups/trademarks.txt) | These search tools are script-driven pages and gave no result list to a plain GET (EUIPO reset the connection). Someone has to search them by hand. |

## Fallback names

Only needed if the collisions above matter more than keeping the word. I checked the same five places for each (crates.io, npm, PyPI, Homebrew formula, GitHub account) plus a GitHub repo-name search: [fallback-names](lookups/fallback-names.txt).

| Name | Result |
|---|---|
| rigyardctl | free in all five, repo-name search 0 |
| rigyard-sched | free in all five, repo-name search 0 |
| yardrig | free in all five, repo-name search 0 |

Domains and trademarks were not checked for these.

## What this says (PROPOSED, not decided)

- **The Rust side is clear.** `rigyard` is free on crates.io, so the crate names in the plan (`rigyard`, `rigyard-core`) are not blocked. Nothing is reserved or published by this ticket, and the packages go to the project's own registry anyway.
- **The command name is the real clash.** Somebody who installed the Python `rigyard` has a `rigyard` on PATH that builds and tests in containers. Two tools answering to one command is worse than two tools with one name on different registries. If I want the word, the plan can ship the command as `rigyardctl` (a symlink name, see the plan) and keep `rigyard` as the product name.
- **The GitHub org is gone.** `rigyard` is taken by an active org in the same space. This does not touch the repository, which stays where it is (the repository rename is a separate decision, see the plan).
- **I am not choosing.** The name stays an open question (OQ-1 in the plan). Until the revised EPIC text settles it, every new name in the plan is written with the placeholder `rigyard`, and the whole plan reads the same with another word in its place.

## Re-checking

The same lookups rerun with the commands in each transcript. They are cheap, and they have to be run again right before any public name is used, because a free name today can be gone next week (the GitHub org above is under two months old).
