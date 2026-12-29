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

Hooks and permissions don't only sit in the settings files. A skill, a command or an agent can bring its own hooks, `allowed-tools`, `tools`, `permissionMode` or MCP servers in the keys at its start, and a skill can run a command before Claude even reads it. All of those are in the same block. What busfactory doesn't know is shown and never dropped: a new key in one of those places, or a hook, a server or a rule in a shape it can't read, is there as it stands in the file. The screen also says how many files it looked at.

The yes is for exactly this version in this folder. A changed prompt, driver file, gate, mode or tool asks again at the next start, and so does a change in what Claude Code itself loads from the project: `.claude/settings.json`, `settings.local.json`, hooks, skills, agents, commands, rules, output styles and plugins, `.mcp.json` and every `CLAUDE.md` and `AGENTS.md`. That goes for this folder, the folders above it up to the top of the repository, and every folder below it, `node_modules` and what git ignores included, since Claude Code loads the skills of a folder as soon as it touches a file there. In a git worktree the skills, agents and commands of the main checkout count too while the worktree has no folder of its own for them, and so does the main checkout's `settings.local.json`. More than 2,000 such files, 16 MiB of them, or 500,000 files and folders to look through is refused with the reason, and nothing is left out quietly. For a project with more than that I raise `limits.max_project_entries`. A folder that can be entered but not listed is named on the screen, since nobody can see what is in it.

If one of those files changes while a journey runs, its next stop waits until I approve again. A route file or a driver file that changes doesn't hold a journey that is already going: it goes on with the version I approved, and only the next start asks. An interrupted journey whose route or drivers changed is not carried on.

It does not cover your own settings (~/.claude), managed settings, plugins installed outside this folder, a CLAUDE.md or a .claude folder above the top of this repository (or above this folder when there is no .git) or in an outer repository, folders beside this one or behind a symlink that a CLI goes into, what the main checkout of a git worktree has besides its skills, agents, commands and settings.local.json, files that a CLAUDE.md imports, .claude/workflows, or scripts and programs that a hook, a gate or a skill starts from elsewhere.

A route that came with a cloned repository is listed and never runs by itself.

A live stop keeps what its driver file says: tools, permission mode and instructions. The driver's `plan` or `dont_ask` wins over the route's mode. The stop's own `model` wins over the driver's, and the screen says where it came from. Tool rules a live CLI can't hold, and a model Claude Code doesn't take, are refused before the start.

`permission_mode` is `default`, `accept_edits`, `plan` or `dont_ask`. There is no value that skips the checks. `mcp` can add `depot_read` and `depot_submit`. `max_cost_usd` ends the journey once the cost adds up to it, and a driver's own `max_cost_usd` ends its stop. A limit on the cost counts every try of a stop and what was spent before a restart. It is Claude Code's own estimate, checked after each message, so every CLI that is working can go over it by one message, and it never fires if Claude Code reports no cost. After a restart a resumed session may count twice, which stops earlier and never later. If busfactory is killed in the middle of a message, the cost of that message was never reported and is not counted. What was spent is kept with the journey, and every resume adds up all of it, whichever way it goes on. When that can't be read, or a CLI worked and never reported a cost, a journey with a limit is not carried on and says why... starting from zero would be no limit at all.

A run can have a limit of its own next to these: the number typed in the MCP form, what is left of `busfactory mcp --max-cost-usd`, or `BUSFACTORY_MAX_COST_USD` in the environment. It works like `[live] max_cost_usd` and whichever is reached first ends the journey. For `route run` and `route resume` it counts the whole run, headless drivers included, as far as their cost is known. A headless Claude Code stop reports its cost only at its end, so it can go over by the whole stop. When busfactory is killed while one works, its cost is never known, and a journey with such a limit is not carried on after that. Codex and Gemini stops report no cost, so no limit on the cost can stop them. What holds there is that each try of a stop ends after 30 minutes at most, and `max_wall_seconds` of the route. The MCP form and `route run` name the stops this is true for. In the terminal UI `BUSFACTORY_MAX_COST_USD` holds for each journey and its live CLIs. There, and for `[live] max_cost_usd` everywhere, only live stops count. The approval screen and `y` name the others. The limit is kept with the journey, so it still holds after a restart, `y` names it, and a resume can lower it but not raise it. Start the route anew for more.

## The tabs

The first tab is the screen there always was. Every journey gets a tab of its own, and with two or more journeys the last tab, `all`, shows every CLI of all of them in one table. A `!` in a title means that journey needs a person.

| Key | What it does |
|---|---|
| `Ctrl+Left`, `Ctrl+Right`, `Alt+1` to `Alt+9` | go to another tab. The journeys never notice |
| `Up`, `Down` | choose a CLI |
| `Ctrl+]` | give the keyboard to the chosen CLI when it is idle or waiting, for a permission prompt or the folder trust question. Every key goes to it until I press `Ctrl+]` again |
| `a` | answer the question a CLI asked with `gate_request`, whichever row is chosen. When several ask, the chosen row comes first and then the oldest question, and the line I type in names the stop. When nobody asks the tab says so |
| `f` | fail the stop of the chosen CLI. The route may try it again |
| `x` | stop the stop of the chosen CLI for good. Other journeys go on |
| `y` | go on with an interrupted journey. It asks first and says at what cost it stops (each working CLI can go over by one message, and stops that are not live do not count), which drivers have a limit of their own, and what was spent, with "at least" when a CLI never reported its cost. A journey with a limit and an unknown cost, or one that went on with `--headless`, is not offered at all: the tab says why and what to run instead |
| `d` | discard an interrupted journey for good |
| `Ctrl+C` | ask about quitting. A second `Ctrl+C` stops every CLI and quits |
| `w` | close the tab, and stop the journey if it is still going. The tab then goes when I leave it |
| `Esc` | back to the first tab. After typed text it first makes the keys work again |

One rule holds for all of it: what a key does changes only through a key I pressed, never because something happened in a journey.

* `f`, `x`, `d`, `w` and `y` open a question with two buttons, and so does quitting. `Keep` (`Not now`, `Stay`) is chosen, so doing it takes `Right` and then `Enter`. Letters do nothing there.
* A tab never goes away or loses the front by itself. When the journey of another terminal ends, or one I stopped with `w`, its tab says `(ended)` and goes when I leave it. My own finished journeys stay until I close them with `w`. The row I chose stays chosen, and `all` stays open when nothing is left in it.
* The line for an answer belongs to one question. When its CLI ends, or asks something else, the line stays with my text, says that nothing is sent, and `Enter` or `Esc` closes it. The next question needs a new `a`.
* With the keyboard given to a CLI, my keys go to that CLI and to nothing else. When it ends they go nowhere until `Ctrl+]`. It is like typing in my own terminal, so a permission prompt that comes up while I type gets the keys too.
* A tab takes no text. The first letter that has no meaning in it, and every letter in one of the questions, counts as the start of a text: the tab says so and ignores all that follows, `Enter` included, until `Esc`, `Up`, `Down`, `Ctrl+]` or another tab. On a small screen the list of CLIs gives way, so that line, the line for an answer and the one about the keyboard are always there. So a question that comes in while I type a sentence gets no part of it. A sentence that starts with `a` while a CLI is asking is an answer, and `Enter` sends it.
* `Enter` in a tab does nothing, so a second line can't end up in a CLI. Pasted text goes into the line for an answer, with a space for every line break, or to the CLI that has the keyboard, and is dropped everywhere else in a tab.

What I type in a tab never reaches the prompt of the first tab. It gets there once I am back in the first tab: with a key that goes there, or by closing or discarding the journey I was looking at.

busfactory never answers a permission prompt for me. I do that in the CLI's own dialog, with the keyboard given to it.

A stop is done when its CLI calls `stop_result`. A turn that ends without it gets one reminder, and after that the tab waits for me. While a question of the CLI is open there is no reminder, and the question stays until I answer it. Once a result is recorded it counts, whatever happens to the CLI after that.

## Limits

| Setting in `config.toml` | Default | Past it |
|---|---|---|
| `limits.max_live_journeys` | 4 | the start is refused |
| `limits.max_clis_per_account` | 4 | the stop waits, and the tab says why |
| `limits.max_concurrent_shifts` | 8 | the stop waits. CLIs and drivers count together |
| `limits.max_project_entries` | 500000 | the approval and the start are refused. It is how many files and folders busfactory looks through for what Claude Code loads. Only my own `config.toml` counts, the `settings.toml` of a project can't change it |

Two stops that may write never share a checkout. The second one waits, whichever journey it is in. The `explore` driver only reads, so its stops run side by side.

## Stopping, and after a restart

* `w`, `Right` and `Enter` in a tab stop one journey, and its tab goes when I leave it. `busfactory route ps` lists the journeys going now, and those that ended to wait for an approval, with the reason (`--json` for scripts), and `busfactory route stop <journey>` stops one from another terminal.
* Quitting busfactory while CLIs work asks once: stay, which is the default, or stop them all and keep the journeys for later. SIGTERM and a closed terminal window do the second without asking.
* After a restart or a crash the tab comes back with a `!` and nothing goes on by itself. `y`, `Right` and `Enter` in the tab go on with all of it: each CLI is started again in its own old session, without sending the task a second time. A result that was already in is not asked for again. If the approval no longer fits, it says so and starts nothing: approve again, or discard the journey with `d`.
* `route run`, `route resume` and `route ps` print the whole command that goes on, with one `--approve` for every stop that waits for me, so I can paste it as it is. The `route approve` command has the folder of the project with it, so it works from anywhere. After a changed file `route approve` comes first. The one thing it can't decide for me is a stop outside a live CLI that may already have done something: there it prints two commands, `--applied` and `--not-applied`.
* If busfactory can't tell whether a task arrived before the crash, it asks. The answers are `send` (a new CLI gets the whole task) and `go on` (the old session carries on).

## Without a terminal

`busfactory route run tour README.md` runs the same journey from a plain shell. There is no tab there to answer a CLI in, so a stop that waits for a person waits... the terminal UI is the better place for a route that asks.

One thing doesn't wait there: when a file changed and the next stop needs a new approval, the run prints the reason and the `route approve` command, ends with exit code 9 and gives its place back. The journey is interrupted and nothing of it is lost. After the approval the `busfactory route resume` command it printed goes on with it. In the terminal UI the stop waits in its tab as before and goes on by itself once I approved.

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

`--headless` runs the live stops as the headless child instead. A permission prompt is a denial there. It is never chosen for me, and a journey that began or went on with it stays that way when it is resumed. The terminal UI doesn't count what headless stops cost, so `y` doesn't go on with such a journey. Its tab shows the `route resume` command, which does count it. An attached client doesn't go on with a journey that has a limit of the run either, unless it has attached stops, for the same reason.

## What is kept

The journal of the CLIs, the results and `live.json` are next to the route's journal under the state directory, and the trace under `traces/`. They hold no prompt text, no screen text and no token. Cost is Claude Code's own estimate, and a number that isn't known is shown as `?`. `live.json` is only for looking at. The journals are what a resume needs, so I leave those alone.
