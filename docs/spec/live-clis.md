# Live CLIs

This is the design for #800: a Route whose Stops run in Claude Code CLIs that stay open, many Journeys at once, one tab each. The types named here are in `crates/busfactory-core/src/live/`, the scripted fake is `busfactory_testkit::live_cli`. How a person uses it is in [LIVE.md](../LIVE.md), and what runs the whole thing over a stand-in for `claude` is `crates/busfactory/tests/live_e2e_800.rs`.

The issue says workflow, step and workflow run. Those are a Route, a Stop and a Journey ([LEXICON](../LEXICON.md)), and the commands stay `busfactory route ...`. A **live CLI** is an interactive `claude` process in a terminal that busfactory owns, working on one Stop Attempt.

## 1. The shape

```text
busfactory (terminal UI or `route run`)
  Registry: every Journey of this process, its limits
    Journey: RouteScheduler + durable journal (unchanged)
      live CLI  <- pty ->  claude  -> hooks and status line -> its hook socket
                                   -> busfactory mcp        -> its ask socket
```

* One CLI per Stop Attempt. A retry starts a new CLI, and two Stops never share a context. What a Stop hands on is its result, through the scheduler, as today.
* The process that starts a Journey owns it: its scheduler, its CLIs and its sockets. There is no daemon (D-391).
* The Route Scheduler, its rules and its journal do not change. A live CLI is one more way to carry out what `Action::Start` asks for.
* Nothing calls a model API, reads a credential or uses an SDK. The child's environment comes from `bounded_env`, which refuses key and token names, so the CLI runs on its own sign-in.

## 2. The pty host

`CliHost::start(CliLaunch, events)` gives a `LiveCli`. There are two implementations, the pty host and the fake.

**Starting.** `rustix` opens the pty (`openpt`, `grantpt`, `unlockpt`, `ptsname`), so the crate stays free of `unsafe`.

1. Open the master and the slave, then set the size. macOS refuses a size on a master whose slave was never opened.
2. Start this same binary in a hidden helper mode, `--busfactory-internal-pty <supervisor pid> <exe> <args>`, with the slave as its three standard streams. The helper calls `setsid`, takes the terminal as its controlling one, and then: on macOS it execs the CLI, on Linux it goes on as the subreaper of D-352 with the CLI as its child, in its own process group. The rule that the old helper mode refuses a terminal on stdin stays for the old mode.
3. The master is close-on-exec. macOS cannot set that in the open call, so opening a pty and every spawn of this host happen under one process-wide lock. Another child that inherited a master would keep a dead CLI's terminal open.

A thread reads the master, since a pty master is not reliable under kqueue. End of file is `EIO` on Linux and a zero read on macOS, and both only mean that the terminal is gone. The exit comes from `wait`.

**Arguments.** Built in one function, from `CliLaunch` only: `--session-id <id>` or `--resume <id>`, `--permission-mode`, `--settings <file>`, `--mcp-config <file> --strict-mcp-config`, `--allowedTools` with the exact names of the busfactory tools this CLI has, and `--model` for the aliases the headless child already takes. The probe has to find every flag, or the start is refused. The permission mode is always passed, so a default in someone's settings that skips the checks does not apply. The prompt is never an argument, because `ps` shows arguments to everyone.

**Settings file.** One 0600 file per CLI, removed with it: the hooks and the status line of section 3, `disableAllHooks: false`, `editorMode: "normal"` (in vim mode my typing would be commands) and `autoContinueAtUsageLimit: false` (a limit ends the turn instead of waiting for hours). The person's own settings, hooks and rules keep working beside it. Only their status line is replaced, in this CLI alone.

**Screen.** Output goes through a terminal emulator (the `vt100` crate, with a row in docs/BUILD.md) into a grid with 1,000 lines of scrollback. `Screen` is text and a cursor. It is for a person to look at. Nothing in busfactory decides anything from it, and it is never written to a journal, a trace, a log or an MCP answer.

**Limits.** Memory is the grid, whatever the CLI prints. A CLI that repaints for hours writes a lot, so there is no total. Past 8 MiB in a second the reader pauses until the second is over and the CLI blocks on its own write. The route's `max_wall_seconds` still ends a Journey.

**Windows** has no pty host here. A Route with a live Stop is refused there, with the reason.

## 3. How the state is known

The settings file names one command for these hooks: `SessionStart`, `SessionEnd`, `UserPromptSubmit`, `PermissionRequest`, `PermissionDenied`, `PreToolUse`, `PostToolUse`, `PostToolUseFailure`, `SubagentStart`, `SubagentStop`, `Notification`, `Stop`, `StopFailure`, `Interrupt`. The command is this binary, `--busfactory-internal-hook <socket>`. It copies stdin to the CLI's hook socket, prints nothing, gives up after two seconds and always exits 0, so it can never answer a permission prompt or hold a turn open. The status line runs it too.

`Hook::parse` reads an event and `Watch` turns events into a `CliState`. The pty host and the fake both run `Watch`, so a test of a Journey sees the states the real host gives.

| State | What put it there |
|---|---|
| `starting` | the process runs and no `SessionStart` has come |
| `waiting: startup` | 20 seconds without a `SessionStart`. Claude Code holds every hook back until its folder trust question is answered, so this usually is that question. It can also be a sign-in or a policy that turns hooks off. The tab says to look at the CLI |
| `idle` | `SessionStart` (not after a compaction), `Stop` with no background task and no scheduled wake-up, `StopFailure`, `Interrupt`, or the `idle_prompt` notice as a backstop for a lost `Stop` |
| `working` | `UserPromptSubmit`, or an answered permission prompt |
| `waiting: permission` | `PermissionRequest`. It ends when that tool ends or is denied, when the turn ends, or when a person types. If the prompt is still up, the `permission_prompt` notice brings the state back |
| `waiting: question` | an MCP server's question |
| `ended` | the process ended: `exited` with a code, `signalled`, `stopped` (busfactory did it) or `lost` (found gone after a restart) |

**Finished** and **crashed** are about the Stop, not the process. A Stop is finished when `stop_result` was called and the turn ended after it. A CLI that ends before that has crashed, whatever its exit code, unless busfactory stopped it.

A recorded result counts, whatever the CLI does after it: an exit, a failed turn or a crash no longer changes it. Only a person's own `fail` or `stop` does.

A turn that ends without a `stop_result` is not taken for success, since the last message may well be a question. busfactory types one fixed reminder. If the next turn ends without a result too, the Stop keeps its place, the tab says it needs a person, and the person can type to the CLI or fail the Stop. While a `gate_request` is open nothing is typed, and the question stays until a person answers it.

A failed turn ends the attempt. `server_error` and `rate_limit` are retryable, but only through the route's own `on_fail`. Every other error is not.

Events of a subagent never end the CLI's turn. Events with a session id that is not the CLI's are dropped, except a `SessionStart`: that is a person's `/clear` or `/resume` in the CLI, and the new id is followed and journaled.

No state change for ten minutes is shown as stalled (`CliRow::stalled`). It is a label. Nothing is stopped because of it.

## 4. Typing a prompt

`LiveCli::prompt` works only in `idle`. In any other state Enter could answer a dialog, so it returns `NotIdle` and types nothing.

`frame` makes three pieces: a typed head that names the delivery id and says the pasted text is the task, the prompt as one bracketed paste (`ESC [ 200 ~` to `ESC [ 201 ~`), and a typed tail with the id again. Claude Code marks pasted text as coming from elsewhere, and the typed head is what makes it my request. The first character is a letter, so the line is never a slash command, a shell line or a memory note.

* All control characters except newline and tab are dropped from the prompt, so text from an earlier Stop cannot end the paste or press a key.
* Over 64 KiB, or empty, it is refused and nothing is typed.
* Enter is sent once the terminal has been quiet for 150 ms after the tail, and only if no hook event came in since the typing began. Otherwise the line is left for a person.
* A person's keys and a delivery cannot mix: while one is being typed the other waits.
* The prompt has arrived when `UserPromptSubmit` carries the head and the tail (`delivered`). If that does not come in 15 seconds, the Stop asks for a person. Enter is never sent a second time.

## 5. Permissions

busfactory never answers a permission prompt of a CLI, and there is no setting for it. The person answers in the CLI's own dialog: the tab passes keys through (section 10). `LiveCli::person_typed` is called from the keyboard only, with no path from MCP or a control socket.

`PermissionMode` has `default`, `accept_edits`, `plan` and `dont_ask`. The mode that skips the checks and the automatic one do not exist in the type, so neither a route file nor a flag can ask for them. A person can still change the mode inside the CLI with its own keys.

The tools passed as allowed are busfactory's own for this CLI. Nothing else is pre-approved.

## 6. Stopping

`LiveCli::stop` sends SIGTERM to the process group, waits up to the grace period (5 seconds, `Limits::grace`), gives the Linux helper up to 3 seconds to end the tree, then sends SIGKILL and ends what is left with the existing sweep or subreaper. A Stop keeps its place until its CLI's whole tree is gone, so a CLI that ignores SIGTERM can hold it about ten seconds. The terminal UI goes on drawing meanwhile, and quitting says on stderr that it is stopping CLIs. Nothing is typed to stop a CLI. The transcript is written as the session goes, so a stopped session can be resumed.

A Journey stops all its CLIs at the same time. When the terminal UI quits it stops the CLIs the same way and leaves the Journeys interrupted, not cancelled. It asks once while CLIs work (stay, or stop them and keep the Journeys for later). SIGTERM and SIGHUP do the second at once. Ctrl+C on `route run` cancels, as for every route. When busfactory dies, the kernel closes the terminals and the CLIs get SIGHUP. On Linux the subreaper also ends the tree.

## 7. Journeys and limits

`Registry` holds every Journey of the process, each with its CLIs, and is built from `JourneyEvent`s only. The owner checks and applies under one lock.

| Limit | Default | Past it |
|---|---|---|
| `limits.max_live_journeys` (new) | 4 | the start is refused, and the message names the limit |
| `limits.max_concurrent_shifts` | 8 | the Stop waits. CLIs and the shifts of the session's own drivers count together |
| `limits.max_clis_per_account` (new) | 4 | the Stop waits. The account is the CLI's config directory, since busfactory does not read its sign-in |
| `limits.max_project_entries` (new) | 500,000 | the approval and the start are refused, and the message names the limit |
| `max_parallel` of the route | 1 | as today, per Journey |
| `max_cost_usd` in `[live]` | none | the going Stops end and no other starts. The sum is the status line's estimate, checked before a CLI starts and after each message, so every working CLI can go over by one message. A driver's own `max_cost_usd` holds per Stop, over all its tries and what it cost before a restart (section 12). Without a reported cost neither can fire |
| the limit of the run: the MCP form, what is left of `--max-cost-usd`, `BUSFACTORY_MAX_COST_USD` | none in the terminal, always one over MCP | the same as `[live] max_cost_usd`, and it counts the headless Stops and the lead of `route run` too, as far as they report a cost: a headless Claude Code Stop does at its end, a Codex or Gemini Stop never. `route::cost_words::stops_once` makes the sentence for the form, the approval screen, `y` and `route run`. It is in the file `max_cost_usd` of the journey, with the cost of everything but the live CLIs in `shift_costs`: a line per amount, and for a headless Claude Code Stop `<stop> asked` before it starts and `<stop> <usd>` once it reported. `live::spent` adds up that file and the journals of the CLIs for every resume, whatever the mode. A resume takes the smaller of the kept limit and what was spent plus its own limit, and is refused when a part of it is not known |
| `max_wall_seconds` | as for every route | counts while a Stop waits too, and frees its place |
| one writing Stop per checkout | always | the Stop waits, across Journeys |

A waiting Stop shows the `Refusal` text as its reason. Waiting Stops start in the order they became ready, across Journeys, and one that cannot start does not hold back one that can.

The limits hold across processes of the same user. The owner takes one numbered lock file per Journey, per CLI and per CLI of an account under `<state>/live/slots/`, and the checkout has a lock of its own there. The kernel drops the locks of a dead process, so nothing has to be cleaned up. `Registry` is asked first, for the message.

Inside a Journey, live Stops run side by side up to `max_parallel`, the way attached Stops do now.

## 8. What a CLI can call

Every CLI gets one MCP server, `busfactory mcp --journey-link <file>`, and no other (`--strict-mcp-config`). With that flag the server has a fixed list and none of its usual surface: no resources, no capability changes, no other `--allow`.

| Tool | `Ask` | What it does |
|---|---|---|
| `journey_status` | `status` | this Journey's Stops and states, and this CLI's own Stop |
| `next_stop` | `next_stop` | the task of this CLI again, for instance after a compaction. After the result it says there is nothing more |
| `stop_note` | `note` | one line for the tab |
| `gate_request` | `gate` | asks the person a question. The answer comes as the tool's result, or, if it takes more than 60 seconds, as the next prompt |
| `stop_result` | `result` | completed or not, and a summary of at most 24 KiB, so it fits into the next prompt. The first one counts |
| the depot tools that read | | with `depot_read` |
| `depot_submit` | | with `depot_submit` |

Handing work to the next Stop is `stop_result`: the summary goes through the scheduler, with the same consent rules for data between accounts as today.

**One Journey only.** No tool takes a journey id, and `Ask` refuses a field it does not know. Which CLI is asking comes from the connection:

* Each CLI has its own Unix socket in a 0700 directory, and its own random 32 byte token in a 0600 file. The token is compared in constant time and dies with the CLI.
* The peer has to be this user and a process below this CLI (`busfactory_supervisor::descends` with the kernel's peer pid). So a CLI that reads another one's token file still cannot use it. The hook socket makes the same check.
* A connection that was closed while the CLI was quiet is opened again inside the call, once. A repeated `stop_result` is safe, since the first one counts.
* Tokens never appear in an argument, an environment variable, a log or the journal.

This keeps a confused or misled model inside its Journey. It is not a wall against a program that runs as you: a shell command you allow in a CLI can do what you can.

A CLI cannot start, stop or approve a Journey. A person's own Claude session can start one, through the usual server with `--allow run`.

## 9. The route file and trust

```toml
name = "fix"

[live]
permission_mode = "default"
mcp = ["depot_read", "depot_submit"]

[[stop]]
driver = "general"
runtime = "cli.claude"
live = true
prompt = "Fix {{input}} and run the tests."
```

`live = true` is valid only with `runtime = "cli.claude"` and not for a native Stop. Without it a `cli.claude` Stop is the headless child it is now, so no route changes its behaviour. An older busfactory refuses the new keys, which is the right answer. The plan has them only when they are set, so existing plans and hashes stay the same.

| | The file may ask | Always a person |
|---|---|---|
| Steps, prompts, drivers, models, limits below the configured ones | yes | |
| A permission mode of section 5, the depot tools | yes, granted with the approval | |
| Gate commands | yes, shown in the approval | |
| Skipping permission checks, other MCP servers, extra arguments or environment | no such key | |
| The first run of a route with live Stops, and the first after any change | | yes |
| Folder trust of Claude Code, its permission prompts | | yes, in the CLI |
| `[approvals]`, `gate_request`, reconciliation, going on after a restart | | yes |

**Approval of a route.** A cloned repository can bring any route file, so opening busfactory in it lists the routes and runs none. A route with live Stops starts only if a person approved exactly this one:

* The digest is SHA-256 over the canonical project path, the `plan_hash` and the hash of every file Claude Code loads from the project: `.claude/settings.json`, `settings.local.json`, `CLAUDE.md`, `CLAUDE.local.md`, `.mcp.json` and what is under `.claude/` in `hooks`, `skills`, `agents`, `commands`, `rules`, `output-styles` and `plugins`, here, in each folder above up to the top of the repository, and in every folder below. `AGENTS.md` counts like `CLAUDE.md`. Below, only `.git` is skipped: Claude Code's documentation does not say that it leaves out ignored folders or `node_modules`, so they count. Links to folders are not followed there. From a git worktree the main checkout's `skills`, `agents` and `commands` count where the worktree has no such folder, and its `settings.local.json` always. Past 2,000 files, 16 MiB, or `limits.max_project_entries` (500,000) entries looked through it is refused, and the message names that setting. A folder that can be entered and not listed counts as an entry of its own and is named on the screen. It is checked again before every live Stop, also after the Stop queued for its place, and a change makes the Stop wait until a person approved it. The route file and the drivers are read once, at the start: a Journey that is going keeps the approved ones, and a resume is refused when they changed. A `route run` without the terminal UI does not wait: the Journey ends as `interrupted` with the reason in `live.json`, exit 9, and can be resumed after the approval.
* It does not cover the person's own settings (`~/.claude`), managed settings, plugins installed elsewhere, folders beside the project or behind a link, scripts a hook or gate starts from elsewhere, or files the CLI reads while it works. The screen has the whole list, and [LIVE.md](../LIVE.md) the same words. The plan covers the file, the prompts, the driver definitions, the gate commands and the `[live]` table. A new busfactory version can change the hash, and then it asks again.
* The approval screen shows the gate commands first, then the hooks and permission rules of the project, then per Stop what really holds (tools, permission mode, model and where it came from, cost, instructions, prompt), and what changed since the last approval. Every text from a file goes through `busfactory_core::shown`: no control, ANSI, bidi, line separator or tag characters, quoted, in a frame, cut with its length named. The person types `all` to see it in full.
* Right above the question the screen repeats the number of gates, hooks and permission rules and the start of each, ten at most, so nothing dangerous can be pushed off an 80 by 24 terminal. A yes is refused while a gate, hook or setting is among the hidden ones. A gate has at most 200 lines and 8 KiB in a route with live Stops. Hooks, tools, permission modes, servers and commands that skills, agents and commands bring in their frontmatter or body are in the same block, and the block says what was looked at. Whatever busfactory does not know, a key or the shape of a value, is shown as raw JSON and never dropped.
* The tools, denied tools, instructions, permission mode and model of the driver go to the CLI as its own flags. What they cannot say, such as an allow rule with a pattern, is refused at compile time. A driver that says `plan` or `dont_ask` wins over the route's mode. A gate that runs a script of the repository is marked, because the digest covers the command and not the script.
* Approvals are in `<state>/live/approvals.json`, 0600, never in the project.
* It is given at a keyboard only: the question `route run` asks on a terminal, or `busfactory route approve <name>`. The terminal UI has no dialog for it and names that command. Without a terminal the start is refused with that command in the message, with the project as `--cwd`. MCP has no tool for it, and `route_run` answers with the same message.
* A bundle's gate still needs `route install --allow gates` first.

**Starting.** `busfactory route run|resume|list` as today, plus `route approve <name>`, `route ps` (the Journeys going now, and those that ended for want of an approval) and `route stop <journey>`. `route run` and `route resume` exit with the lead's code only when the Journey completed: 6 refused, 7 cancelled, 9 needs a person, 10 failed. The MCP tools stay `route_list`, `route_run`, `execution_status`, `execution_cancel` and `journey_resume`. The run they start has no terminal, so a CLI in it that waits for a person says so in `execution_status`, and the person can end it or resume it in the terminal UI.

Another process reaches the owner of a Journey through the Journey's operator socket, with the same directory and token rules. It takes `stop` and nothing else.

## 10. Tabs

* The first tab is the screen there is now. Each Journey of this process gets a tab when it starts, and so does each live Journey of this project that another process owns, marked read-only.
* A tab shows the Stops and their states, the CLIs with state, time, tokens and cost, the questions waiting for a person, and the `Screen` of the chosen CLI without its colours.
* Switching a tab changes what is drawn. No Journey, CLI or socket knows which tab is in front. Ctrl+Left and Ctrl+Right go to the previous and next tab and Alt+1 to Alt+9 to a tab by its number. On a Journey's tab Up and Down choose the CLI, Ctrl+] gives the keyboard and takes it back, `a` answers a `gate_request` (of the chosen CLI if it asks, else the oldest question, and the line names the Stop), `f` and `x` fail or stop one Stop, `w` closes and Esc goes back to the first tab. With two or more Journeys the last tab is one overview of all their CLIs, with the reason each waiting Stop waits.
* A tab whose Journey needs a person has a mark in its title, and the mark is a character, not only a colour.
* **Keys to a CLI.** `Ctrl+]` on a CLI in `waiting` or `idle` gives it the keyboard. It is the only key busfactory keeps, and it takes the keyboard back. Until then every key, Ctrl+C and Esc included, goes to the CLI, and nowhere once that CLI has ended. It is not Enter, because Enter ends a typed line and the next line would go to the CLI.
* **What a key means.** It changes only through a key the person pressed, never through an event. `Tabs::apply` and `Tabs::follow` change what is known about Journeys. The selected tab, the chosen row, the keyboard, the answer line and an open dialog change in `Tabs::key` only. So a tab whose Journey ended stays, is marked `(ended)` and goes when the person leaves it, and an answer line whose question is over stays, sends nothing and closes with Enter or Esc.
* **Text in a tab.** A letter without a meaning, or any letter in a dialog, starts a text. The tab says so and ignores everything up to Esc, Up, Down, `Ctrl+]` or a change of tab. Otherwise the `a` in the middle of a sentence would mean something else as soon as a CLI asks. That line, the answer line and the keyboard line are always drawn, and the list of CLIs gives way.
* **Asking first.** `w`, `f`, `x`, `d`, `y` and quitting open one kind of dialog. The button that changes nothing is chosen, Left and Right choose, Enter confirms, Esc leaves it, and letters do nothing. `y` names at what cost the Journey stops, the limits of its drivers and what was spent, worked out from `plan.json` and the journal of the CLIs by the same code a resume uses. When that code would refuse, `y` says why and offers nothing. A dialog whose reason is over by the time it is confirmed does nothing and says so.
* **Why not.** When `y`, `a`, `f` or `x` cannot do what was asked, the tab says why, in full.

## 11. Telemetry

`JourneyEvent` is the one feed. The tab, the telemetry view, OTEL and MCP all read what `Registry` makes of it.

* The owner writes its `Journey` as `<journey>/live.json`, 0600, by rename, at most once a second, and at once when a cost or the reason of a held Stop changes. Another process reads that, and takes the Journey for live only while its lock is held: the lock is `<journey>/live.lock`, which the writer takes when it starts. A question or note a CLI wrote is cut to 200 characters in the file. It holds no prompt, no screen text and no token. It is for looking at and nothing is decided from it, so a Journey goes on without it. Only its tab and its row in `route ps` need it.
* Hook events also go through the existing `Normalizer` into the trace under `<state>/traces/<journey>/`, metadata only, so `/runs` and the OTEL export work as they do for a headless Stop. The journey's spans leave the machine only when the person sets `OTEL_EXPORTER_OTLP_ENDPOINT` (docs/OTEL.md).
* Cost is `cost.total_cost_usd` from the status line. Claude Code computes it itself, so it is kept and shown as an estimate. Tokens are the sum of the usage numbers in the CLI's own transcript, one per message id. What is missing is shown as unknown, never as zero. After a `/clear` both go on counting from what was there.
* The view lists every CLI of every Journey: state, time in the state, time per Stop, tokens, cost, stalled, last failure. `execution_status` gets the same rows in an optional `clis` field, and the held Stops with their reasons in an optional `waits`.

**The transcript.** D-355 keeps transcripts of a person's own sessions behind an opt-in. For a session that busfactory started, it reads two things without it: usage numbers, and whether a delivery id is there (section 12). Text is not kept or shown.

## 12. Journal and restart

The scheduler's journal stays as it is, version 2. CLI facts go to a second file, `<journey>/clis-<attempt id>.jsonl`, with its own version 1. An older busfactory does not look at it. A line of a newer version is refused. A fact of the same version that this build does not know is read as `unknown`, and then a person decides.

A `CliRecord` names its CLI by a uuid (`cli`). It is written and synced **before** the thing it announces: `starting` before the spawn, `prompt_sending` before the first key, `result` before the answer to `stop_result`. `cost` is written before the new number is shown or checked against a limit. `started`, `prompt_seen`, `session` and `ended` follow what they report. Prompts are kept as a hash.

**Cost.** `cost` holds what one CLI cost so far. A resume adds up the last number of every CLI, per Stop, and gives the sums to `Journeys::begin`, so there is no moment without them. A Journey with a limit is refused when the sum is not known: the journal is missing or damaged, a CLI got a prompt and has no `cost`, or a Stop finished and the journal has no CLI for it. The message says which, and gives the `route run` command that starts the route anew with the same input.

After a restart the Journey is `interrupted` and its tab says so. Nothing goes on by itself. One yes from a person (`y` in the tab and its dialog, or `route resume <journey>` with `--approve` for the held Stops) goes on with all of its live Stops, and the approval of section 9 is checked again. `d` discards the Journey instead, after its dialog: it is cancelled for good. That yes covers nothing else: an approval the route itself asks for is still asked. A driver session attached over MCP cannot give it.

`route run`, `route resume`, `route ps` and the message of a Journey in `waiting_approval` print the same command, made in one place (`durable::resume_command`): it plays the resume on a copy of the scheduler and names every Stop that would wait. `--approve` of a live Stop also answers its `requires_reconciliation`, because the CLI journal says what became of it: its CLI goes on in its session, or it never started one.

No CLI process is adopted. Its terminal is gone with the old process and cannot be opened again. What is carried on is the session. If a process with the recorded pid **and** start time is still there, it is ended first, because two processes on one session would write into one transcript.

`recover` says what to do with each CLI:

| Last fact | `Next` | |
|---|---|---|
| `starting`, `started` | `StartFresh` | nothing was asked yet, so a new CLI with a new session |
| `prompt_sending` | `LookForDelivery` | if the transcript has the delivery id, as the next row. If not, or it cannot be read, a person says in the tab `send` (a new CLI, the whole task) or `go on` (the old session) |
| `prompt_seen`, also of the CLI this one replaces | `ResumeSession` | a new CLI with `--resume` and one fixed prompt: go on with the Stop and finish with `stop_result`. The task is not sent again |
| `result` | `ReportResult` | no CLI. The recorded result goes to the scheduler, if it is not there already |
| `ended` by itself, no result | `ReportEnd` | no CLI. The attempt failed |
| `ended: stopped` or `lost` | as before it | it was a shutdown |
| `unknown` | `AskPerson` | |

Never done twice: a prompt that was seen, a result, a Stop with side effects that the scheduler put into `requires_reconciliation` (it is asked about first, as now), and a gate command whose verdict is recorded.

## 13. The headless child

It stays the way a `cli.claude` Stop runs without `live = true`. It is never chosen quietly. If the pty host cannot start (Windows, a CLI without the flags), the Journey is refused before its first Stop, and the message names `busfactory route run --headless <name>`. That flag is a person's, it is kept with the Journey for a resume, and it runs every live Stop as the headless child, where a permission prompt is a denial and `[live] mcp` gives nothing. The terminal UI does not count what headless Stops cost, so `y` refuses such a Journey and names the `route resume` command.

## 14. The parts

This is how the work was split. Each part writes its red tests first, against the fake or a stand-in script, never the real CLI. A part puts its code in its own new files and adds only the calls it needs to shared ones.

| Part | Owns | Gives the others |
|---|---|---|
| 800.1 pty host | `busfactory-supervisor/src/pty/`, the hidden modes in `main.rs` | `PtyHost: CliHost` |
| 800.2 journeys and limits | `busfactory-core/src/live/{run,slots}.rs`, `registry.rs`, the live branch in `route/host.rs`, the two limits in `config` | `Journeys`: start, stop, `Registry` snapshot, `broadcast` of `JourneyEvent` |
| 800.3 MCP and start | `busfactory-control/src/journey.rs`, `busfactory-mcp/src/journey.rs`, `busfactory-core/src/live/approval.rs`, `[live]` in `route.rs` and `compile.rs`, the new `route` commands | the link of a CLI: `open(cli, caps, Sender<Asked>)` gives the MCP config path and `bind(pid)` |
| 800.4 tabs and telemetry | `busfactory-tui/src/journeys/`, `live.json`, the `clis` field, OTEL rows | |
| 800.5 journal and resume | `busfactory-core/src/live/{journal,resume}.rs` | `record(cli, CliFact) -> io::Result<()>`, synced, and `resume(journey)` |

`CliState`, `JourneyEvent`, `CliFact` and `Ask` are shared. A part that needs a change there makes it in a commit of its own and tells the others.
