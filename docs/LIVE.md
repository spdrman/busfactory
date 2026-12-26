# Routes in live Claude CLIs

A route can run its stops in real Claude Code windows, as if I had opened them myself, with one tab per journey. I can watch them, answer their questions and take the keyboard at any time. The design is in [spec/live-clis.md](spec/live-clis.md)... this page is how to use it.

## What it needs

* The `claude` program on the `PATH`, signed in. busfactory looks for a version it can use before the first stop starts, and says why when there is none.
* Linux or macOS. On Windows a route with live stops is refused, and `--headless` is the way to run it.
* Nothing else. A route whose stops are all live needs no busfactory account and no lead when it starts from the terminal UI.

## A route that is safe to try

This one reads a file and asks me a question. Save it as `.busfactory/routes/tour.toml` in a project:

```toml
description = "Reads one file, asks what I want to know, changes nothing"

[live]
permission_mode = "default"

[[stop]]
id = "read"
driver = "explore"
runtime = "cli.claude"
live = true
prompt = "Read {{input}} and sum it up in five lines. Do not change, create or run anything."

[[stop]]
id = "ask"
driver = "explore"
runtime = "cli.claude"
live = true
prompt = "This is a summary of {{input}}: {{prev.summary}}. Ask me with gate_request which part I want to know more about, then explain that part in three lines. Do not change, create or run anything."
```

```
busfactory route approve tour
busfactory
/route run tour README.md
```

`route approve` shows the stops, the prompts, the gate commands, the permission mode and the tools, and starts nothing. It wants a `yes` typed at a keyboard. The yes is for exactly this version in this folder: a changed prompt, driver file, gate, mode or tool asks again. A route that came with a cloned repository is listed and never runs by itself.

`permission_mode` is `default`, `accept_edits`, `plan` or `dont_ask`. There is no value that skips the checks. `mcp` can add `depot_read` and `depot_submit`.

## The tabs

The first tab is the screen there always was. Every journey gets a tab of its own, and with two or more journeys the last tab, `all`, shows every CLI of all of them in one table. A `!` in a title means that journey needs a person.

| Key | What it does |
|---|---|
| `Ctrl+Left`, `Ctrl+Right`, `Alt+1` to `Alt+9` | go to another tab. The journeys never notice |
| `Up`, `Down` | choose a CLI |
| `Enter` | give the keyboard to a CLI that is idle or waiting, for a permission prompt or the folder trust question. Every key goes to it until `Ctrl+]` |
| `a` | answer a question the CLI asked with `gate_request` |
| `f` twice | fail this stop. The route may try it again |
| `x` twice | stop this stop for good. Other journeys go on |
| `w` | close the tab. A journey that is still going asks first, and keeping it is the default |
| `Esc` | back to the first tab |

busfactory never answers a permission prompt for me. I do that in the CLI's own dialog, with the keyboard given to it.

A stop is done when its CLI calls `stop_result`. A turn that ends without it gets one reminder, and after that the tab waits for me.

## Limits

| Setting in `config.toml` | Default | Past it |
|---|---|---|
| `limits.max_live_journeys` | 4 | the start is refused |
| `limits.max_clis_per_account` | 4 | the stop waits, and the tab says why |
| `limits.max_concurrent_shifts` | 8 | the stop waits. CLIs and drivers count together |

Two stops that may write never share a checkout. The second one waits, whichever journey it is in. The `explore` driver only reads, so its stops run side by side.

## Stopping, and after a restart

* `w` and then `s` in a tab stops one journey. `busfactory route ps` lists the journeys going now and `busfactory route stop <journey>` stops one from another terminal.
* Quitting busfactory (`Ctrl+C` twice) ends every CLI and leaves the journeys interrupted. It doesn't ask first.
* After a restart or a crash the tab comes back with a `!` and nothing goes on by itself. `y` in the tab goes on with all of it: each CLI is started again in its own old session, without sending the task a second time. A result that was already in is not asked for again. If the approval no longer fits, it says so and starts nothing.
* If busfactory can't tell whether a task arrived before the crash, it asks. The answers are `send` (a new CLI gets the whole task) and `go on` (the old session carries on).

## Without a terminal

`busfactory route run tour README.md` runs the same journey from a plain shell. There is no tab there to answer a CLI in, so a stop that waits for a person waits... the terminal UI is the better place for a route that asks. As with every route, the exit code of `route run` is the lead's and not the journey's.

`--headless` runs the live stops as the headless child instead. A permission prompt is a denial there. It is never chosen for me.

## What is kept

The journal of the CLIs, the results and `live.json` are next to the route's journal under the state directory, and the trace under `traces/`. They hold no prompt text, no screen text and no token. Cost is Claude Code's own estimate, and a number that isn't known is shown as `?`.
