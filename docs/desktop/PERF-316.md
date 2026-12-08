# Performance and data scale (#316, B3.3)

I measured the Rust side of the bridge before and after, fixed what was slow there, and put bounds on what the window holds and asks for. The webview numbers are further down, with what's still missing.

## Targets

The latency targets are the ones in [B1.5-phase1-gate.md](B1.5-phase1-gate.md) (first render, selection, live append, burst, pan and zoom, start, and the bridge budgets). #316 adds these bounds, which are counts and so are checked by ordinary tests:

| Bound | Value | Test |
|---|---|---|
| Runs held by the bridge | 4, and 200,000 events across them; the one asked for always stays | `scale_316` |
| Rows or spans in one reply | 500 | `scale_316`, `paging_311` |
| One reply | under 1 MB | `scale_316` |
| Pages a list holds in the window | 8 of 200 rows | `data/scale.test.tsx` |
| Requests out per list, edge panel and tool list | 1 | `data/scale.test.tsx` |
| Agents on the canvas | 200 | `data/scale.test.tsx`, `model.test.tsx` |
| One agent's rows and numbers | look only at that agent's events | `scale_316` |
| Attempt numbers | read no event | `scale_316` |
| Run list | reads a trace again only when its file changed | `scale_316` |

## Rust bridge

Mercury (Apple silicon, Linux aarch64 container, 2 cpus, 4 GB, no swap), rustc 1.89 release build, 2026-12-08, through the bench queue. Other containers were on the host, so read these as before and after observations, not as clean benchmarks. No webview is involved.

Datasets: `crates/aibus-bridge/tests/common_316` (a lead, a tree of subagents with fan-out 4, tool calls spread over them). medium is 10,060 events and 50 agents, large is 100,060 events and 500 agents. Method: `probe_316.rs`, wall time of one request through `handle_json`, median of 5 to 30 asks. Before is b3efaaa, after is this branch.

```
cargo test -p aibus-bridge --release --locked --test probe_316 -- --ignored --nocapture
```

| ms | medium before | medium after | large before | large after |
|---|---|---|---|---|
| first load of a run (target 100 / 1000) | 160 | 85 | 2037 | 957 |
| event list, newest 200 | 0.82 | 0.81 | 0.60 | 0.57 |
| event list of one agent | 4.65 | 0.77 | 44.6 | 0.72 |
| first search over the run | 22.0 | 12.2 | 213 | 137 |
| waterfall window | 0.82 | 0.68 | 0.82 | 0.80 |
| attempt metrics | 4.30 | 0.01 | 40.2 | 0.04 |
| agent metrics | 0.62 | 0.11 | 11.1 | 0.19 |
| 500 events by cursor (target 5 / 10) | 1.03 | 1.05 | 1.17 | 0.83 |
| after an append: graph delta | 0.15 | 0.16 | 0.19 | 0.28 |
| after an append: event list | 0.66 | 0.54 | 0.77 | 0.85 |
| after an append: waterfall | 3.63 | 1.15 | 30.9 | 7.52 |
| after an append: attempt metrics | 4.70 | 0.05 | 41.9 | 0.08 |
| list of 20 runs, first time | 1444 | 817 | 1637 | 679 |
| list of 20 runs, again | 1374 | 0.49 | 1595 | 0.42 |

(The 20 listed runs have at most 50 agents and about 4,000 events each in both columns, so the two list numbers per side are the same measurement twice.)

Largest reply: 186 KB. Memory the process gained by holding one run: about 36 MiB at medium and 180 to 210 MiB at large, so the 200,000 event ceiling is about 400 MiB.

What changed:

* A trace is parsed in one pass per line and, past 4,096 lines, on several threads. Lines that aren't a plain current event still go through the old checks.
* The bridge indexes each agent's events and keeps each attempt's totals as events arrive.
* The waterfall order uses the per-agent call lists instead of looking every call up again.
* The run list keeps each row until its file changes.
* The run cache drops the run left longest instead of starting over, and has an event ceiling.

Still growing with run length: the waterfall order is rebuilt after an append (1.2 ms at medium, 7.5 ms at large), and a first search walks every event. Both are inside the live-append budget, but the first one misses the "p95 at the end is at most 1.5x the start" budget on the Rust side while the waterfall is open.

## Window

A list asked one question at a time before only while its name stayed the same: every keystroke in the search box started another request. It's one per list now. The edge and tool panels of the inspector did the same on every change of the selected node, and are one at a time too. Metrics are already limited to once a second (#311). Lists keep the 8 pages nearest the screen.

The canvas stays capped at 200 agents, as the targets say. #316 proposed 500 visible nodes; I didn't raise the cap, because nothing has been measured that would justify it. I added no web worker either: the transforms work on a capped graph and a capped window.

## Webview

WEBVIEW_PLACEHOLDER

macOS (WKWebView) is not measured. The owner steps are in [VERIFY-MACOS.md](VERIFY-MACOS.md); until they're run there is no macOS number of any kind.
