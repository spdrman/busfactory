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

`route approve` starts nothing. At the top it shows the gate commands, then the hooks and permission rules Claude Code would load from the project, and after that what holds for each stop: tools, permission mode, model, cost limit and the prompts. Text from a file is always quoted inside a frame, with control and invisible characters taken out and counted, and a long text is cut and says how long it is. `all` shows everything in full, and only `yes` approves.

Right above the question the screen says it once more: how many gates, hooks, permission rules and other settings there are, and the start of each on one line. It fits a terminal of 80 by 24. When there are more than ten it says how many are missing, and while a gate, a hook or a setting is among those a `yes` is not taken before I typed `all`. A gate of more than 200 lines or 8 KiB is refused, since nobody reads that before saying yes.

Hooks and permissions don't only sit in the settings files. A skill, a command or an agent can bring its own hooks, `allowed-tools`, `tools`, `permissionMode` or MCP servers in the keys at its start, and a skill can run a command before Claude even reads it. All of those are in the same block, and so is every key busfactory doesn't know. When there is nothing, the screen says which files it looked at.

The yes is for exactly this version in this folder. A changed prompt, driver file, gate, mode or tool asks again, and so does a change in what Claude Code itself loads from the project: `.claude/settings.json`, `settings.local.json`, hooks, skills, agents, commands, rules, output styles and plugins, `.mcp.json` and every `CLAUDE.md` and `AGENTS.md` up to the top of the repository. If one changes while a journey runs, its next stop waits until I approve again.

It does not cover your own settings (~/.claude), managed settings, a CLAUDE.md above the top of this repository (or above this folder when there is no .git) or in an outer repository, a CLAUDE.md in a folder below this one, files that a CLAUDE.md imports, .claude/workflows, or scripts and programs that a hook, a gate or a skill starts from elsewhere.

A route that came with a cloned repository is listed and never runs by itself.

A live stop keeps what its driver file says: tools, permission mode and instructions. The driver's `plan` or `dont_ask` wins over the route's mode. The stop's own `model` wins over the driver's, and the screen says where it came from. Tool rules a live CLI can't hold, and a model Claude Code doesn't take, are refused before the start.

`permission_mode` is `default`, `accept_edits`, `plan` or `dont_ask`. There is no value that skips the checks. `mcp` can add `depot_read` and `depot_submit`. `max_cost_usd` ends the journey once the cost adds up to it, and a driver's own `max_cost_usd` ends its stop. A limit on the cost counts every try of a stop and what was spent before a restart. It is Claude Code's own estimate, checked after each message, so every CLI that is working can go over it by one message, and it never fires if Claude Code reports no cost. After a restart a resumed session may count twice, which stops earlier and never later. If busfactory is killed in the middle of a message, the cost of that message was never reported and is not counted.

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
| `y` | go on with an interrupted journey |
| `d` twice | discard an interrupted journey for good |
| `Ctrl+C` | ask about quitting. A second `Ctrl+C` stops every CLI and quits |
| `w` | close the tab. A journey that is still going asks first, and keeping it is the default |
| `Esc` | back to the first tab |

busfactory never answers a permission prompt for me. I do that in the CLI's own dialog, with the keyboard given to it.

A stop is done when its CLI calls `stop_result`. A turn that ends without it gets one reminder, and after that the tab waits for me. While a question of the CLI is open there is no reminder, and the question stays until I answer it. Once a result is recorded it counts, whatever happens to the CLI after that.

## Limits

| Setting in `config.toml` | Default | Past it |
|---|---|---|
| `limits.max_live_journeys` | 4 | the start is refused |
| `limits.max_clis_per_account` | 4 | the stop waits, and the tab says why |
| `limits.max_concurrent_shifts` | 8 | the stop waits. CLIs and drivers count together |

Two stops that may write never share a checkout. The second one waits, whichever journey it is in. The `explore` driver only reads, so its stops run side by side.

## Stopping, and after a restart

* `w` and then `s` in a tab stops one journey. `busfactory route ps` lists the journeys going now, and those that ended to wait for an approval, with the reason (`--json` for scripts), and `busfactory route stop <journey>` stops one from another terminal.
* Quitting busfactory while CLIs work asks once: stay, which is the default, or stop them all and keep the journeys for later. SIGTERM and a closed terminal window do the second without asking.
* After a restart or a crash the tab comes back with a `!` and nothing goes on by itself. `y` in the tab goes on with all of it: each CLI is started again in its own old session, without sending the task a second time. A result that was already in is not asked for again. If the approval no longer fits, it says so and starts nothing: approve again, or discard the journey with `d` twice.
* If busfactory can't tell whether a task arrived before the crash, it asks. The answers are `send` (a new CLI gets the whole task) and `go on` (the old session carries on).

## Without a terminal

`busfactory route run tour README.md` runs the same journey from a plain shell. There is no tab there to answer a CLI in, so a stop that waits for a person waits... the terminal UI is the better place for a route that asks.

One thing doesn't wait there: when a file changed and the next stop needs a new approval, the run prints the reason and the `route approve` command, ends with exit code 9 and gives its place back. The journey is interrupted and nothing of it is lost. After the approval `busfactory route resume <journey>` goes on with it. In the terminal UI the stop waits in its tab as before and goes on by itself once I approved.

With `--json` the events on stdout hold the input I gave the route and what the lead said, so think about that before sending them to a shared log.

The exit code of `route run` and `route resume` is the lead's only when the journey went all the way:

| Code | The journey |
|---|---|
| 0 | completed, and the lead ended well |
| 2 | was not started, since the route needs an approval first |
| 6 | was refused, for instance because it is already running, or was never started |
| 7 | was cancelled |
| 9 | needs a person: an approval, a question or a decision after a crash |
| 10 | failed |

`--headless` runs the live stops as the headless child instead. A permission prompt is a denial there. It is never chosen for me.

## What is kept

The journal of the CLIs, the results and `live.json` are next to the route's journal under the state directory, and the trace under `traces/`. They hold no prompt text, no screen text and no token. Cost is Claude Code's own estimate, and a number that isn't known is shown as `?`.
