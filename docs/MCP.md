# busfactory mcp

`busfactory mcp` is an MCP server. A client (an editor, a chat app, a coding assistant) starts it, and from then on it can read your routes and your driver roster, check a draft, and see what a route would do, all without a model being called. It is the other direction from the `[mcp.<server>]` tables in your config: those make busfactory a client of somebody else's tools, and this makes busfactory a server for yours. The two do not share anything.

Out of the box the server is read-only. `--allow write` and `--allow run` add the write and run tools, each described below. When the client can be asked, the write and run tools also stop and ask you to confirm first (see Confirmation), and `--confirm never` turns that off.

## Setting it up

The server speaks stdio by default (and loopback HTTP on request, see the end of this page), so the client only needs the command:

```json
{"command": "busfactory", "args": ["mcp"]}
```

Where that goes depends on the client:

* **Claude Code**: `claude mcp add busfactory -- busfactory mcp`
* **Claude Desktop**, **Cursor** and most editors with an `mcpServers` map: add `"busfactory": {"command": "busfactory", "args": ["mcp"]}` to it.
* **Anything else**: run `busfactory mcp`, send it `server/discover` (or `initialize`) on stdin and read JSON-RPC lines on stdout.

The project is the directory the client starts the process in (or `--cwd <dir>` in `args`). The user's routes and drivers are the ones in your config directory. `busfactory mcp` reads no key, account or config file for a tool, so it works with no account set up.

Protocol versions: `2026-07-28` (stateless, `server/discover`) and `2025-11-25` (`initialize`) both work. The server is `busfactory` plus the crate version.

## What the flags add

The surface is fixed when the process starts, and nothing a client sends can raise it. A tool that is off is not listed, and calling it by name is `-32602`, the same as a tool that never existed.

The values `--allow` takes and the names `/mcp allow` takes are one list (`busfactory_core::mcp_caps::ALL`), and a test fails when a tool names a capability that is not in it, so a tool cannot ship that the keyboard has no way to switch on. `all` is not a value of `--allow`: it is for the keyboard and the config (see Capabilities at runtime).

| Flag | Adds | In this release |
|---|---|---|
| none | the read tools, resources and prompts below | yes, the default |
| `--allow write` | `route_create` and `route_update` | yes |
| `--allow gates` | a written route may carry `gate` commands; needs `write` (exit 2 otherwise) | yes |
| `--allow run` | `route_run`, `driver_run`, `execution_status`, `execution_cancel` and `journey_resume` | yes |
| `--allow-tool <pattern>` | pre-approves a tool for runs (the only pre-approvals a run gets) | yes |
| `--max-executions N`, `--max-concurrent-executions N`, `--max-cost-usd X` | the execution caps below (10, 1 and `limits.max_cost_usd`); need `--allow run` | yes |
| `--max-route-stops N` | the most stops `route_create` and `route_update` accept (default 32, at least 1); needs `--allow write`. The 64 KiB size cap does not move | yes |
| `--no-provenance` | leave the `# written through busfactory mcp` line out of written files | yes |
| `--confirm elicit\|never` | whether a write or a run asks you first when the client can be asked; `elicit` is the default, see Confirmation | yes |
| `--allow session-list` | `session_list`: the live terminal sessions you can reach | yes |
| `--allow session-status` | `session_status`: lead, model, cards and open permission prompts of a live session | yes |
| `--allow session-send` | `session_send`: a prompt to the lead of a live session, as if typed | yes |
| `--allow session-command` | `session_command`: a slash command line in a live session, through the same parser as typing | yes |
| `--allow session-cancel` | `session_cancel`: cancel a run of a live session | yes |
| `--allow session-transcript` | `session_transcript`: a run's transcript and the session log, redacted | yes |
| `--allow permission` | `session_permission`: answer a permission prompt, only in a session started with `--control-permission` | yes |
| `--allow attach` | `busfactory_attach`, `next_stop`, `stop_result`: attach an open driver session to a live session and run stops on it, only in a session started with `--control-attach` (see Attached sessions) | yes |
| `--allow attach-run` | `attached_route_run`, `attached_journey_status`, `attached_journey_cancel`, `attached_journey_resume`: start, watch, cancel and resume a route run whose stops all go to this attached session, only in a session started with `--control-attach` (see Attached sessions) | yes |
| `--allow present` | `session_present` and `route_show_in_session`: a read-only panel on the screen, only in a session started with `--control-present` (see Attached sessions) | yes |
| `--allow tools` | `tool_add`, `tool_list`, `tool_remove` and the `extension_*` tools: add and remove tools and extensions on the running session (see Tools and extensions) | yes |
| `--depot` | the depot tools that submit and read: `depot_submit` sends a workspace to the fleet and runs a command there (see depot) | yes |
| `--coordinator <name>` | with `--depot`: which fleet to use, a name from the `[coordinators.<name>]` tables of the depot config; without it the `[client]` one | yes |
| `--allow depot-control` | `depot_cancel`, `depot_retry` and the fleet tools `depot_yard_maintain`, `depot_bus_check_in`, `depot_bus_check_out`, `depot_bus_role`, `depot_guard_update` and `depot_cache_drop`; needs `--depot` (exit 2 otherwise) | yes |
| `--allow depot-setup` | `depot_setup_plan`, `depot_setup_apply` and `depot_setup_verify`, the guided fleet setup; needs `--depot` and a `setup.toml` beside the depot config naming `address`, `coordinator_image` and `build_root` (exit 2 otherwise) | no, the keyboard's |
| `--allow <command>` | one command tool each: `route-pack`, `route-install`, `route-diff`, `route-manifest`, `route-export`, `driver-new`, `driver-import`, `config-init`, `project-init`, `transfer-create`, `logbook-new`, `logbook-update`, `memory-add`, `memory-index`, `skill-import`, `session-prune`, `extensions-test`, `driver-eval`, `config-edit` (see Command tools) | yes |
| `--session <id>` | the live session the session tools act on; without it, the only live one (see Live sessions) | yes |
| `--http <ip:port>` | the same server over Streamable HTTP on loopback, see below | yes |
| `--origin <value>` | one more `Origin` the HTTP server accepts (repeatable, needs `--http`) | yes |

## Read tools

The seven tools below, and the ones in the next section, are read-only (`readOnlyHint`), never destructive and never open-world. Each has an `outputSchema`, and the result is in `structuredContent`. The text block holds the same JSON under a one-line header saying it is data, with busfactory's own markers escaped and a "cut at" note past 32 KiB. `structuredContent` is never cut.

| Tool | What it does |
|---|---|
| `route_list` | every route of the project and of the user, loose files and `.busfactory` bundles, with the parse error of a broken file; `bundle` names the bundle a route came from, and `ok` and `runnable` are false for a broken file and for a bundled route with a gate (its `error` says how to trust it; an older client that reads `ok` as "can run" stays right) |
| `route_get {name, scope?}` | the file text, its SHA-256 `revision` and the parsed stops |
| `route_explain {name, scope?}` | one paragraph per stop (which driver, what it reads, what blocks it, how often it retries) and the data flow between stops; a connection `from: 0` is the route input |
| `route_validate {name?, scope?, toml?}` | an existing route or a draft `toml`, checked against the real roster (built-in, project, user); same shape as `busfactory route validate --json`, so a draft that names an unknown driver is `ok: false` with the stop number |
| `route_dry_run {name, scope?, input}` | each prompt rendered with the input (a later stop's summary shows as `<summary of stop N (driver)>`), the gates as text, the driver each stop resolves to, and the budgets |
| `driver_list` | the drivers a stop can name, as `busfactory driver list --json`; a driver that preloads skills has a `skills` list of names, and when the project or the user has skills the answer also has a top-level `skills` list (`name`, `scope`, `path`, `description`; the winner of each name, no `skills.extra_dirs`). Both are left out when empty, so the answer for a setup without skills is what it was |
| `route_plan {name?, scope?, toml?}` | the compiled plan of an existing route or a draft, the same JSON `busfactory route plan --dry-run --json` prints (`docs/schemas/route/plan-v2.json`): stops with prompt and driver hashes, typed connections, fan-out, envelope, approvals, the invocation each stop would get, the routing decisions and a `plan_hash`. A route that does not validate, misses a capability or carries something credential-shaped gets an `isError` and no plan |

`route_plan` came with the compiler (#283) and is listed after the six older tools, which keep their names, arguments and output schemas. For a route that uses routes they answer inside the same schemas: `route_get` shows the stops' four old fields, and `route_explain` and `route_dry_run` follow the routes (a stop's `{{prev.summary}}` is the stop its one route comes from). `route_validate` also reports a stop that `requires` a capability its driver has no tool for. `route_run` starts a route the route scheduler (#288) runs as well as a chain (#480, see Runs below), and still refuses one that neither can run, before it starts anything.

`scope` is `project` or `user`; left out, the project's file wins. The read tools see the routes inside `*.busfactory` bundles in both directories, read in memory through every bundle check (`docs/spec/06-cli.md` section 9); inside one directory a loose file wins over a bundled one of the same name, and `path` is the bundle's. Budgets in `route_dry_run` are the built-in defaults, because the server does not read `config.toml`. Likewise, `drivers.extra_dirs` is not on the roster.

## More read tools (the rest of the CLI)

These sit on the default surface too, each with the same `readOnlyHint`, an `outputSchema` and an input that refuses a field it does not name. They read files and nothing else: no credential is looked up, no provider is called and no process is started, so they work with no account set up. What leaves goes through the redactor, and paths are shown relative to the project or to `~`.

| Tool | CLI command | What it does |
|---|---|---|
| `driver_show {name}` | `driver show` | one driver definition in full, with its scope and path |
| `driver_where` | `driver where` | the directories definitions are read from, and whether each exists |
| `driver_stats {name, last?}` | `driver stats` | runs by status, turns and cost over the newest `last` (20) shifts |
| `skill_list`, `skill_show {name}` | `skill list`, `skill show` | the skills of the project and the user, and one body |
| `account_list` | `account list` | name, provider, label, how the key is held (a word such as `env` or `keyring`), default model, enabled. Never a key, and not where it lives |
| `saved_session_list`, `saved_session_show {id}` | `session list`, `session show` | the sessions `busfactory run` saved (`session_list` is the live terminal sessions, which needs its own `--allow`) |
| `transfer_list {topic?}`, `transfer_show {path?, topic?}` | `transfer list`, `transfer show` | transfers, newest first. A `path` has to be a `.yaml` file under the transfer directory |
| `logbook_show {topic?}` | `logbook show` | the logbook of a topic, section by section |
| `memory_recall {query, k?}` | `memory recall` | the best matches in the memory, logbook and transfer files. The index is built in memory for the call, so nothing on disk changes |
| `recorded_runs_list`, `recorded_runs_inspect {run, node?, event?}` | `runs list`, `runs inspect` | the recorded runs under the state directory's `traces`, which a client cannot point elsewhere |
| `recorded_runs_replay {run, events?}` | `runs replay` | one recorded run replayed offline as text, or with `events` the stored JSON lines; cut at 64 KiB of text or 1000 events, with `truncated` set |
| `recorded_runs_compare {a, b, result_a?, result_b?}` | `runs compare` | the JSON of `--json runs compare`; the evaluation results are objects in the call, never file paths |
| `recorded_runs_repro {run}` | `runs repro` | the JSON of `--json runs repro` |
| `recorded_runs_rerun {run}` | `runs rerun` | says what the command says (a rerun is not available yet) and starts nothing |
| `saved_session_log {id}` | `session log` | the commits of a saved session, oldest first, at most 1000 |
| `saved_session_replay {id}` | `session replay` | `{hash}`, as `--json session replay` |
| `saved_session_resume {id, run?, message?}` | `session resume` | loads the session in memory and answers the summary `--json session resume` prints; `run` and `message` are refused as the command refuses them |
| `saved_session_export {id, format?}` | `session export` | only with `--allow session-transcript`, since it returns conversation text. The transcripts as Markdown or redacted JSON lines, cut at 64 KiB; it returns the text and writes no `export/` file |
| `driver_validate {path?}`, `skill_validate` | `driver validate`, `skill validate` | the report of `--json driver validate` and `--json skill validate`; findings are an answer, so a report with `ok: false` is not an error. They run the `busfactory` binary of this server, because the check needs the providers of the build |
| `config_path`, `config_show`, `config_validate` | `config path`, `config show`, `config validate` | where the config lives, the merged config, and whether the files load (`ok: false` with the reason when not) |
| `timetable_print {name?, bin?}` | `timetable print` | the crontab line, launchd plist and systemd units of a `[[timetable]]`. Installs and writes nothing; `bin` has to be an absolute path |
| `doctor` | `doctor` | the build, whether the config loads and whether the directories exist. It skips the keychain and provider checks of the command, since those need a credential lookup |
| `version` | `version` | the version of this build |

Left out on purpose: `sessions list` (it asks the `claude` binary for its sessions, which starts a process, and the live sessions are `session_list` under `--allow session-list`), `account show` and `account test` (they resolve a credential), and `doctor --session` and `doctor --depot`.

## Write tools (`--allow write`)

| Tool | What it does |
|---|---|
| `route_create {name, scope, toml}` | writes a new route file. `{name, scope, path, revision, warnings}` |
| `route_update {name, scope, toml, expected_revision}` | replaces one. The file's current SHA-256 (what `route_get` calls `revision`) has to equal `expected_revision`, or nothing is written and the error carries the current one |

`create` is idempotent and not destructive; `update` is destructive. What a write has to pass, in this order, with nothing on the disk until the last stop:

* The name matches `^[a-z0-9][a-z0-9_-]{0,63}$`. It is a name, never a path: `../x`, `/etc/x`, `~x`, `X` and 65 characters are refused.
* The text is at most 64 KiB (65536 bytes) and 32 stops (`--max-route-stops N` at startup changes the stop cap, nothing a client sends does; the size cap is fixed), and `route_validate`'s checks pass with no errors (warnings come back in the result). `busfactory route validate` and `route_validate` warn when a route is over either number and name it, so a file the CLI runs but `route_create` would refuse is not a surprise. Stops whose summary nothing reads come back as one warning that lists their stop numbers (the first one is its `stop`), not one per stop; a stop that ends a branch on purpose says `output = "none"` and is left out of it. Text a redactor would change, a credential, is refused and never echoed.
* A stop with a `gate` is refused unless the server was started with `--allow gates`. A gate is a shell command busfactory runs as you when the chain reaches that stop, so a remote author writing one is writing code that runs later. `route_validate` and `route_dry_run` always show the command text.
* The directory is the scope's `routes` directory, resolved through symlinks, and it has to land exactly where it should: a symlink out of it is refused, and so is a route file that is itself a link. The user directory is created when missing; the project scope needs `.busfactory/` to exist already.
* The file is written with the atomic write (a temp file under a random name made with `O_CREAT|O_EXCL`, so a symlink planted in the directory is never written through; fsync; rename; then a check that the result is a plain file), mode 0600, and starts with `# written through busfactory mcp, <time>`. An update keeps the line the file already had instead of adding another.

`route_create` and `route_update` write single loose files, never a bundle. The project scope is the directory the server was started in (`--cwd`, or its working directory), and busfactory does not walk up from it: a session started in another directory, a subdirectory included, does not see a project route written here. That is why a route written through MCP could be missing from `/route list`. `route_list` and `busfactory route list` say where each route came from; use `scope: "user"` for a route every session should see.

At most 10 writes a minute per process. Nothing here can reach `.busfactory/settings.toml` or `config.toml`: the name rule and the directory check leave no path to them.

## Run tools (`--allow run`)

| Tool | What it does |
|---|---|
| `route_run {name, scope, input, approve?}` | starts the route and answers at once with `{execution, status: "starting", session}` (`session` is `null` until the run has made one). `approve` lists stops whose hold is the client's to give (see Routes on the route scheduler) |
| `journey_resume {journey_id, approve?}` | carries a stopped or interrupted scheduled run on by the `journey_id` that `execution_status` showed, as a new `run` handle, like `busfactory route resume`. It answers like `route_run`, counts against the same caps and is asked about the same way |
| `driver_run {name, input}` | starts one driver (a built-in, or one in the project or user definitions: this server refuses a driver that lives only in the config's `drivers.extra_dirs` or `trusted_dirs`, before it asks. A driver that overrides a built-in or a user one from there is shown, with its file, and runs as the form showed it) the same way and answers the same way. The caps below count it together with `route_run`, it is asked about like `route_run` (see Confirmation), and it is refused for a name no driver has |
| `execution_status {execution, wait_ms?}` | `{execution, status, stop, attempts:[{stop, driver, status, failure?}], usage, exit_code, session, tail, verified, route_scheduler?}`. `wait_ms` is capped at 30 000 and returns early on any change. `route_scheduler` is there once a scheduled run has planned (see Scheduler routes) |
| `execution_cancel {execution}` | cancels and answers with the final status; on a finished run it changes nothing |

A run is a child `busfactory run --route <name> --json` of the server process, started with the permission mode `dont-ask` on its command line, `BUSFACTORY_I_KNOW` removed from its environment and `--allow-tool` as its only pre-approvals. The input of a run is not on that command line: the server starts the child as `busfactory run --route <name> -- -`, writes the input to the child's stdin and closes it, so nothing can answer a prompt through it either. A command line is readable by every local user with `ps` for as long as the process lives, and the input may hold a key. No file is written for it, and every trailing newline and carriage return of the input is dropped (`busfactory run` does that to any prompt it reads from stdin). The argument form of `busfactory run` (`busfactory run --route <name> <input>`) still works for people typing it, and it is visible to every local user in `ps` and in shell history; the server never uses it (`docs/spec/06-cli.md` says the same). A tool call that would ask is therefore denied, never queued, and `bypass` cannot be reached through the server whatever its own environment says. Each run has its own session directory with the commit log and the redacted transcript, and nothing starts until the first `route_run`, so a client that only reads never causes a credential lookup. The one file `--allow run` makes the server read is `config.toml`, for the default of `--max-cost-usd`.

`route_run` does not start a route from a `.busfactory` bundle that has a `gate`: a bundle is someone else's file and the gate is a shell command that would run as you, so it waits until the user installs the bundle with `busfactory route install <file> --allow gates` (which writes it as a loose file of theirs). Nothing a model can call trusts a bundle.

**Routes on the route scheduler (#480).** A route that uses routes, `[limits]`, `[approvals]`, a `parent`, `isolation` or a vendor CLI runtime goes to the route scheduler (#288) and its journal, the same path `busfactory route run` takes; a plain chain stays on the chain runner. The child is still `busfactory run --route <name> -- -` with the input on stdin, so nothing about how a run starts changes. `route_list` and `busfactory route list` say which one a route uses (`runner`: `chain` or `route_scheduler`, an optional field of each `route_list` item that older clients can ignore) and stop calling a route scheduler route "not runnable"; a route neither runner can start (the openrouter runtime, say) still starts nothing, with the reason.

Once a scheduled run has planned, `execution_status` gains `route_scheduler: {journey_id, state, live, stops, running}`. Each stop is `{stop, driver, parent, status}` with `status` one of `queued`, `held`, `running`, `done`, `failed`, `skipped`, `cancelled`, `interrupted` or `needs_reconciliation`; a held stop also lists what it waits for in `held_for`. `running` names the stops going at once, and a stop the journal calls running while no process holds the run is shown as `interrupted`. `journey_id` is what `journey_resume` takes. The view is read from the run's journal without changing it, and the stops are not the model's words, so they are not wrapped as data.

When a stop of a live Journey needs a new approval, `execution_status` has `waits`, one `{stop, reason}` per stop, also after the run ended for it. When the run is a Journey with live CLIs (#800) and the process that owns it still holds its lock, it also has `clis`, one row per CLI: `stop`, `attempt`, `account`, `state`, `needs_person`, `started_ms`, `ended_ms`, `in_state_ms`, `stop_ms`, `usage`, `stalled` and `failure`. `usage` is `null` while nothing is known, and its `estimated_cost_usd` is `null` when only the tokens are, so an unknown number is never read as zero. The field is not there for any other run, and older clients that do not look for it see no change.

*Approval.* `approve` is the MCP form of `--approve <stop>`, with one difference: a client can only give the yes that the route does not keep for a person. A stop that the route's own `[approvals]` holds (and any other hold that is not a transfer consent) is held for the keyboard, and `route_run` or `journey_resume` with that stop in `approve` is an `isError` that starts nothing; so is naming a stop the route does not have, or one that is not waiting. The answer to "did this cut-off stop happen" (`--applied`, `--not-applied`) is a person's too, and there is no MCP form of it.

*Caps.* The three caps count what the route scheduler runs. `--max-executions` is charged one execution for a chain and, for a scheduled route, the most driver runs its plan says it can start (`envelope.worst_case_driver_shifts`, so routes back and retries count; a resume is charged the stops it has left), and a start that would pass the cap is an `isError`. `--max-concurrent-executions` bounds the stops that may run at once as well as the live runs: each live run holds as many slots as stops it may run at once, a scheduled run is started with `--max-parallel` set to its width, cut to what is left when it is wider (the plan and its hash are not touched; the route scheduler records the cap in the run's journal), and one that finds no slot left is an `isError`. `running` never lists more than the cap. `busfactory route run|resume` and `run --route` take `--max-parallel N` for the same purpose; it only ever lowers the route's own limit. `journey_resume` only resumes a run of a route this project has, that a run may start (the gate trust of `route_run`) and that has not changed since it was planned. `--max-cost-usd` goes to the child as its cost cap, so every stop it starts spends from the one budget. The rate limit, `--confirm` (a resume asks for the name of the route the run was planned from) and `--allow run` apply as before.

`status` is the lead's final status in `snake_case` once the process has ended (`completed`, `partial`, `failed`, `cancelled`, `denied`), `starting` and `running` before that. `exit_code` is the exit code of `busfactory run` (06 section 3, so 8 for a budget and 7 for an interrupt). What the server redacts of a child's events: the strings of an attempt (its name, status and failure), the run id and the session are redacted whole, as the child sent them, before they are stored (the failure before its 300 byte cut). The text for the tail and the log (the stream, a summary, a failure of no attempt, stdout and stderr lines) is stored raw, about 28 to 36 KiB more than what is shown, and is redacted when it is read: the whole buffer goes through the redactor first and is cut to the last 4 KiB (the tail) or the last 256 KiB (the log) after. So a key the child sent in pieces over several stream events, a private key block sent a line at a time and a token of any length are whole when the redactor sees them, and a cut falls in text that is already replaced. The result goes through the redactor once more on the way out. What this does not cover:

* Text from another source between the pieces of a secret (a stderr line between two stream pieces) leaves no pattern to match, as it never did.
* The context patterns (`bearer`, `api-key-field`, `assignment`) match a name together with its value, so they still miss a value whose name was cut off, which can happen at the start of the stored window.
* When the cut falls just before a context name that was whole but inside a token (`x.|Bearer <value>`, `x.|api_key: <value>`), the move past the token takes the name with it, and a value that only its name marks (no key shape of its own) is then shown, if the redaction also shrinks the buffer so that the start of the window is shown (one unterminated `-----BEGIN PRIVATE KEY-----` line does that). A `name=value` pair goes whole only when the value is token characters to its end (`=` counts as one). With a character outside the token set in it, such as a quote, `!` or `@` (`x.api_key="v"`, `--api-key="v"`, `x.password=hunter!v`, `x.token=ab@v`), a cut inside the name moves on to just after that character, and the rest of the value shows.
* The start of the stored window can hold the rest of something that began before it. The window starts after the next line start, or else (when the cut falls inside a token) after the next character a key cannot contain, within 4 KiB of the cut, which removes the rest of a key. But one unterminated `-----BEGIN PRIVATE KEY-----` line is enough to make the redaction shrink the buffer so that the start of the window is shown, and the body lines of a private key whose BEGIN line was cut off then show.
* A read in the middle of a run can show the first piece of a key that is still arriving, since a piece of a key too short for any pattern matches none.
* The raw text sits in the server's memory until it is cut off.
* The server's redactor holds the patterns but no registered secrets (the server process registers none), so a secret that only the child knows by value is covered only by the child's own redaction of each event.

`tail` is the last 4 KiB of the redacted report, under a line saying it is data, with busfactory's own markers escaped.

The caps are process flags, so a model can neither see nor change them:

* `--max-executions` (10): the eleventh `route_run` is an `isError`.
* `--max-concurrent-executions` (1): a second execution while one is live is an `isError`.
* `--max-cost-usd` (`limits.max_cost_usd`): what all runs of this server may cost together. Each run gets a limit when it starts, and that amount is kept for it until it ends, so starting ten at once doesn't get past the cap. The limit is the smallest of the number you typed in the form, what is left of the cap and `limits.max_cost_usd`. Without a typed number a run gets its share of what is left, by the slots of `--max-concurrent-executions` it takes, which is all of it when one run goes at a time. The answer to `route_run`, `driver_run` and `journey_resume` has it as `max_cost_usd`. When the run ends I count what it really cost and the rest is free again. A run that was killed before it could say what it cost counts for all it was given, or for what it really spent when that is known and more, and the refusal says how much is held for it.

  The limit is for the whole run: the lead, every driver it starts and every live CLI. It holds next to the limits of the route and of its drivers, and whichever is reached first ends the work. It is checked after each message, so every shift or CLI that is working can go over by one message. A `driver_run` that reaches it ends with exit code 8. In a route the stop fails with that reason and nothing else starts, with 8 or 10. A headless Claude Code stop reports its cost only at its end, so it can go over by the whole stop. Codex and Gemini stops report no cost, so the limit can't stop them, and in a route with only such stops it stops nothing. What holds there is that each try of a stop ends after 30 minutes at most, and that no stop starts after `max_wall_seconds`. The cap of the server doesn't count them either. The limit is stored with the journey, and a resume can lower it and never raise it. If a live CLI or a headless Claude Code stop worked and never reported a cost, for instance because the run was killed in the middle of it, the journey is not resumed. Start it anew for a higher limit.
* 5 `route_run` and `driver_run` calls a minute, together.

When stdin closes (or the HTTP server stops) every live run gets SIGINT, 10 seconds to write its snapshot, and then a kill. Handles live as long as the process; a handle from an earlier process is an unknown one.

## Command tools (one `--allow` each)

These run a busfactory command that changes something, for a client that was given the one capability and nothing else. `--allow write` and `--allow run` do not switch any of them on, and a tool that is off is not listed and answers `-32602`, like one that never existed.

| Tool | `--allow` | Runs |
|---|---|---|
| `route_pack {names, output, description?, with_drivers?, force?}` | `route-pack` | `route pack`, the bundle lands inside the project |
| `route_install {file, user?, force?}` | `route-install` | `route install`, never with `--allow gates` |
| `route_diff {a, b}` | `route-diff` | `route diff` (reads only, so it does not ask first) |
| `route_manifest {target, input?, rerun_of?}` | `route-manifest` | `route manifest`, the input goes on stdin |
| `route_export {target, dir?, apply?}` | `route-export` | `route export` |
| `driver_new {name}` | `driver-new` | `driver new` |
| `driver_import {dir}` | `driver-import` | `driver import` |
| `config_init` | `config-init` | `config init` |
| `project_init` | `project-init` | `init` |
| `transfer_create {outcome?, goal?, now?}` | `transfer-create` | `transfer create` |
| `logbook_new {topic}` | `logbook-new` | `logbook new` |
| `logbook_update {section, text, append?}` | `logbook-update` | `logbook update` |
| `memory_add {text, type?, scope?}` | `memory-add` | `memory add` |
| `memory_index` | `memory-index` | `memory index` |
| `skill_import {dir}` | `skill-import` | `skill import` |
| `session_prune {older_than?}` | `session-prune` | `session prune` |
| `extensions_test {target}` | `extensions-test` | `extensions test` |
| `driver_eval {name, timeout_secs?}` | `driver-eval` | `driver eval`, with the cases of `.busfactory/evals/<name>/` only; it asks first, says it starts one run of the driver per case and then each case's `done_when`, and the scorecard comes back as `--json driver eval` prints it. At most 5 starts a minute, 600 seconds in all |
| `config_edit {key, value}` | `config-edit` | sets one `table.name` of the user `config.toml` in `ui`, `persist` or `memory`, keeping the comments and the rest of the file; it asks first and says the key and the value |

`driver-eval` and `config-edit` are the keyboard's to grant, like the other command capabilities: a client cannot switch them on for itself. `config_edit` can never widen what a session may do. It refuses every table but `ui`, `persist` and `memory`, so permissions, `control.mcp_allow`, accounts, providers, tools, hooks, limits and directory settings stay with the person; after the edit the whole config is loaded again, and if anything outside the edited table would differ, or the file would no longer load, nothing is written. A value that looks like a credential is refused, and neither the audit line nor an error carries it.

A call starts `busfactory --cwd <project> <command> ...` as a child of the server, so there is one implementation of each command and this page does not describe a second one. The answer is `{command, exit_code, stdout, stderr}` (the last 32 KiB of each, redacted), and a non-zero exit is an `isError` with the stderr. What every call passes, in order:

* Arguments the schema forbids are `-32602`. Options come first and the positionals after a `--`, so a value that starts with a dash is only text.
* An argument the redactor would change is refused and nothing starts: a command line is readable by every local user with `ps`. A task input (`route_manifest`) goes on stdin instead.
* A path (`output`, `file`, `dir`) is relative, inside the project, with no `..` and no leading dash.
* The write rate limit (10 a minute, shared with `route_create` and `route_update`), then the retype confirmation when the client can be asked (the `name` argument, or the tool's own name for a command with none, see Confirmation). `--confirm never` turns it off.
* The child runs without `BUSFACTORY_I_KNOW`, with no stdin unless the tool sends an input, and is stopped after 120 seconds.
* The audit line is tagged `via: "mcp"`.

`extensions install` and `extensions update` are `extension_install` and `extension_update` under `--allow tools` (see Tools and extensions). Left out on purpose: `driver eval`, `runs rerun` and `sessions fork` start model runs that the execution caps do not count (their rows say so). `route run` and `route resume` are `route_run` and `journey_resume` under `--allow run`, which #484 (J10, #480) provides. A headless `run` is `driver_run` under `--allow run`, which keeps the run caps (`--max-executions`, `--max-concurrent-executions`, `--max-cost-usd`). None of the commands above starts a model run, so those caps do not apply to them.

## Scheduled runs

`busfactory mcp` starts a run when a client asks. For a run that starts without anyone asking (every morning, say) a scheduler outside busfactory starts the same child, and busfactory does not install or keep that scheduler. There is no daemon: `docs/DECISIONS.md` (D-391) says why, and what would reopen it.

The command is `busfactory run --driver <name> --permission-mode dont-ask --cwd <project> -- '<prompt>'`. Nothing can answer a prompt, so a tool call that would ask is denied; add `--allow 'bash(cargo *)'` for what the run may do. Put the cost limit in `BUSFACTORY_MAX_COST_USD` (it holds for the whole run with all its drivers and live CLIs, and the run ends with exit code 8 when it is spent), and use a full path to the binary, since cron, launchd and systemd do not have your `PATH`. The prompt is on the command line here, so keep keys out of it.

Write the run as a `[[timetable]]` in the user config (spec 07 section 3; a project's `settings.toml` can't set one, it is ignored with a warning) and let `busfactory timetable print [<name>]` render it. It prints a crontab line, a launchd plist and a systemd service with its timer, and nothing else: it installs nothing, starts nothing and writes no file. `--bin <path>` sets the binary (default: this one) and `--json` gives the same text as data. `cron` is five fields; a day of month together with a day of week is refused, because cron runs on either and launchd and systemd only on both.

| Form | Where it goes | Then |
|---|---|---|
| crontab line | `crontab -e` | nothing to load; cron mails the output, a `%` in the prompt is already escaped |
| launchd plist | `~/Library/LaunchAgents/busfactory.<name>.plist` | `launchctl bootstrap gui/$(id -u) <file>`; add `StandardOutPath` and `StandardErrorPath` if you want the output |
| systemd units | `~/.config/systemd/user/busfactory-<name>.service` and `.timer` | `systemctl --user enable --now busfactory-<name>.timer`; `journalctl --user -u busfactory-<name>` has the output |

What a scheduler should do with the exit code of `busfactory run` (06 section 3):

| Exit | Meaning | Do |
|---|---|---|
| 0 | the lead completed | nothing |
| 5 | the provider failed after its retries | try again later; the next tick is usually enough |
| 7 | interrupted (SIGINT or SIGTERM) | nothing, or look at why it was stopped |
| 8 | the token or cost budget was spent | raise `max_cost_usd` or shrink the prompt; do not retry in a loop |
| 9 | the journey of a route needs a person | look at it, then `busfactory route resume <journey>` |
| 3, 4 | config or driver definition invalid; no credential | fix it, a retry will fail the same way |
| 6, 10 | a tool was denied, or the run failed or ended partial | alert someone; add an `--allow` or fix the prompt |
| 1, 2 | unexpected error, usage error | alert someone |

Two limits to know. A run started this way is its own process, so `--max-executions` and `--max-concurrent-executions` do not see it; a scheduler that fires twice at once runs twice, and the cost limit is per run. And on Linux an unattended run still waits for the descendant sweep (#352).

## Live sessions (`--allow session-*`)

The session tools act on a terminal session that is already open (`busfactory` on a terminal), not on a run the server starts. Whatever a client sends goes into my session as if I had typed it, shows on my screen at once and is tagged as sent through MCP. Each tool has its own `--allow` value (table above) and is not listed without it; calling one that is off is `-32602`.

**Not on Windows.** The live session is reached over a Unix socket with owner checks, so on Windows `busfactory mcp` refuses to start with a `session-*`, `attach`, `present` or `permission` flag, `busfactory sessions` (and `/sessions` and `/tap`) refuses, and the control switches (`--control-*`, `[control]`) are warned about at startup and then ignored.

| Tool | What it does |
|---|---|
| `session_list` | `{sessions:[{id, cwd, lead, model, started}]}`, oldest first |
| `session_status` | `{lead, cards:[{shift, driver, model, status, via?, client?}], permissions:[{id, shift, driver, tool, summary}], client, queued:[{send, position, shift, client, text}]}`; `queued` lists the prompts sent while the lead is at work, until it is done |
| `session_send {text}` | the text as a prompt on my prompt line: a message to the running lead, or the lead's first prompt. The answer is `{accepted, messages, send, run, position, lead_busy}`: `send` counts the sends of this session, `shift` is the run the prompt belongs to (a run it started, else the lead's), and `position` is 0 when it started or the lead is idle, else its place in `session_status`'s `queued` list. A slash line is refused (use `session_command`) |
| `session_command {line}` | a slash line through the parser the prompt line uses, so the same refusals apply: `/login <provider> <key>` is refused with the key `[redacted]`, and `/login <provider>` is refused too because it opens a masked key entry. On top of that, what a line would do decides what stays mine, never its name, so aliases and later commands are covered: ending the session (`/quit`, `/exit`, `/q`), any confirmation (`/logout`, `/clear`, `/cancel` on the lead), writing files (`/route save`, `/transfer`, `/logbook`), a screen or menu with live letter keys: `/route list`, `/route show <name>`, `/drivers`, `/accounts`, `/model` and `/log` are answered with structured content read from the session and nothing opens on my screen, and the ones that have no answer yet (`/runs`, `/sessions`, `/tap`, `/depot`, `/login`) or that move the focus are refused even when I am idle because my next keystroke would drive them; every refusal names the MCP tool that covers the command, or says that none does yet, and an answered line is tagged `mcp` in the session log, and opening or closing an inert screen (`/help`, `/cost`, `/status`) while I have a screen or a menu open, a field being edited, or text on the prompt line. Each refusal is one line, on my screen too |
| `session_cancel {shift}` | `/cancel @<shift>` as typed: an id, a prefix of one, a driver or `lead`. A driver is cancelled at once; the lead asks first, so a client cannot cancel it (only the keyboard answers a confirmation) |
| `session_transcript {shift?, limit?, since?}` | the shift's transcript (the lead's without `shift`), its last 32 KiB, wrapped as data with busfactory's markers escaped, and the session log as plain JSON rows (`{"at", "actor", "text", ...}`, no graph tags): the last `limit` rows (100 without it, newest last) at or after `since` (ms since the epoch) |
| `session_permission {id, decision}` | answers the permission prompt my screen shows (`allow`, `allow_session`, `deny`). Only with `--allow permission` here **and** a session started with `busfactory --control-permission`; without the second, the session refuses and the prompt stays mine |

**Which session.** `--session <id>` names one. Without it the server uses the only live session, and when there are several it refuses each call and lists them (id, directory, start time), so a client never lands in the wrong one by accident. No session is looked up or connected to until the first session call.

**The socket.** A terminal session opens a Unix socket at `$XDG_RUNTIME_DIR/busfactory/sessions/<session>.sock` (where there is no `XDG_RUNTIME_DIR`, as on macOS, `$TMPDIR/busfactory-<uid>/sessions/`, or `/tmp/busfactory-<uid>/sessions/` when the `$TMPDIR` one would put a socket past about 100 bytes, which macOS's default `$TMPDIR` does, because `sun_path` takes 104 there; `XDG_RUNTIME_DIR` is always used as it is). The `sessions` directory and the one above it are 0700 and have to be mine, and the directory above those (`XDG_RUNTIME_DIR`, the temporary directory or `/tmp`) has to be mine or root's and sticky if others can write to it; anything else is refused, never repaired, the socket and the two files next to it are 0600: `<session>.token` (32 random bytes as hex) and `<session>.json` (id, pid, directory, lead, model, start time). All three go when the session ends, and a session that died without cleaning up leaves a socket nobody answers on, which the next session to start removes, along with its two files. A new socket is bound under a temporary name and linked to its real one only once it listens, so two sessions starting at once never sweep each other, and a session only ever removes the socket it made. There is no TCP and no remote option. `busfactory --no-control` opens no socket at all. A session whose socket cannot be opened says so in its log pane (``io error in control socket, so `busfactory mcp` will not find this session: ...``, with the home directory shown as `~`) as well as in the log file, and carries on without it.

**Who gets in.** In this order: the peer has to be my own user (the kernel's peer credentials on the connection), its first line has to be `{"hello":1, "token":..., "client":...}` with the token from the file (compared in constant time, within 5 seconds), and no other client may hold the session: one controlling client at a time, and a second one is refused until the first goes. At most 16 connections may be waiting to say hello; past that a new one is closed at once. A client that says nothing for 10 minutes is disconnected so the next one can come in. On its side `busfactory mcp` checks the same directories, that the socket file is mine, and (from the kernel's peer credentials) that the process behind it is mine, before it reads the token or sends it. The screen says when a client connects and when it goes (`mcp <client> connected`), and the status bar shows `mcp <client>` while it is there.

**Framing and limits.** One JSON object per line each way, like the headless control channel: `{"id":n, "op":"status"|"send"|"command"|"cancel"|"transcript"|"permission", ...}` and `{"id":n, "ok":true, "result":...}` or `{"id":n, "ok":false, "error":"..."}`. A line is at most 400 KiB (a 64 KiB text even with every character escaped, plus the envelope); a longer one is refused and the connection closed. The session takes 60 lines a minute, and 10 of them may change it; the limits belong to the session, so reconnecting does not refill them. A call the session does not answer within 30 seconds (an editor open, say) is answered with an error saying nothing was done, and the session drops it rather than doing it late, so a retry never acts twice. On the server, a text or a line over 64 KiB is an `isError` that sends nothing, and `session_send`, `session_command`, `session_cancel` and `session_permission` share a limit of 10 a minute per process.

**The tag.** Everything a client sends reaches the session as `Msg::Via { client, msg }`, where `msg` is exactly what the keyboard would have produced for the same line, and it takes the same path a key does. Its session log rows carry `via: "mcp"` and the client's name and show an `mcp` badge in the actor column; a run it starts carries the same two fields in its meta; the transcript line of its prompt or message has them too, and `busfactory session export --format md` heads that message `user, via mcp (<client>)`. The commit log has them in `model:last_msg`. The server's audit line for a session tool adds `via: "mcp"` and `session`.

**Redaction.** The session redacts every answer with its own redactor (the patterns and every secret the session has registered) before it writes it to the socket, and the server redacts it again before it leaves, like `execution_status`. The transcript is wrapped as data. What this leaves: text that no pattern recognises and that the session never registered as a secret (a password typed into a prompt, say) is shown as it is, as it would be on the screen; and the transcript is the last 32 KiB of the run's text, so a long secret cut at that edge loses its start, which can leave the rest unrecognisable.

Answering a permission prompt from a client is not the relay that E12 in `DECISIONS.md` rules out for the runs the server starts: those stay on `dont_ask`. Here it is my own session, it takes an opt-in at both ends (`--allow permission` on the server, `--control-permission` on the session), a client can only answer the prompt my screen shows, and the answer is tagged like everything else.

**Untrusted input.** A client is not me. Its text is a user message from a client, tagged as such; a tool result that quotes it is data like any other; and with `--confirm elicit` the four tools that change the session ask first (see Confirmation). Its name is cut to ASCII letters, digits, space, `.`, `_` and `-` (32 at most) before it reaches my screen, the log or an export heading, and what it sends wears an `[mcp <client>]` badge in the run's transcript on screen.

## Connecting to a session that is already open (#478)

A Claude Code session that was open before busfactory started does not need a restart. Install the hooks once
(`busfactory sessions hooks install`; it reads `CLAUDE_CONFIG_DIR` by itself, so `--config-dir` is only for another
directory, and it shows the diff and asks), or add busfactory as an MCP server in that session. The session's first hook
event names its inbox socket (`messagingSocketPath`, `uds:<absolute path>`), and busfactory keeps it, so the session is
reachable from then on. `busfactory sessions list` ends each Claude Code row with `connectable` or with what is missing:
`no hooks`, `no inbox socket` or `attach not accepted` (the `--json` rows carry the same words in `missing`). The accept
lives in the running busfactory, so a command run outside it always reports `attach not accepted`.

`busfactory sessions send` and an attached stop reach such a session, still after a confirm of the exact text. The
session's own permission prompts stay with the person at that terminal: busfactory never answers one, never types a key
and never changes a setting, and a send is one `{"text": ...}` line that says it is not a permission answer.

**Which allow list applies.** An attached stop runs in the attached session, so the allow list of the attached session applies,
not the driver's tool list of a route stop: the `tools`, `requires` and `[approvals]` of the stop's driver do not bound it.
What bounds it is what the session was allowed to do in its own settings. To keep that visible, the session declares what
its stops need with `busfactory_attach {requires: [...]}` (ten entries at most), and the accept prompt shows it
(`needs Read, Bash(git diff:*)`). It is information for the person at the keyboard, not a grant.

## Claude Code plugin

The repo carries a Claude Code plugin that loads `busfactory mcp` in any Claude Code session, so the tools show up as native tools without a per-project `claude mcp add`. Install it from a checkout (or the repo URL):

```
claude plugin marketplace add <path to this repo>
claude plugin install busfactory@busfactory
```

The plugin lives in `integrations/claude-code/busfactory/`. Its `.mcp.json` starts `bin/bf-mcp.sh`, which runs `busfactory mcp --client-name claude-<pid>`, so every Claude process gets its own client name and two sessions never collide on it (the session takes one connection per name). The wrapper uses the `busfactory` on your PATH, or `BUSFACTORY_BIN`.

By default it grants `session-list`, `session-status`, `session-send`, `session-command`, `session-cancel`, `session-transcript`, `permission`, `attach`, `present` and `attach-run`; `BUSFACTORY_MCP_CAPS` (comma separated) replaces that list. `session_list` and `session_status` need no accept. What acts on the session waits for you at the busfactory keyboard: type `/attach control present on` for panels, `/attach control attach on` for attached stops and `/attach control permission on` if you want a client to answer permission prompts, then accept the first request from `claude-<pid>` in the pop-up. One controller at a time: `session_send`, `session_command`, cancel, permission, `session_transcript` and panels (`session_present`) take the slot, and `session_list`, `session_status` and attach never do. The plugin also ships a skill that tells Claude all of this. `tools/release-gate/check-claude-plugin.sh` checks the manifests, the wrapper and that every capability it grants is one `--allow` accepts.

## Attached sessions (Phase 1 spike, #322)

An agent session that is already open (Claude Code, say) can attach to a live busfactory session. It is still
experimental: the pull leg only. #353 adds `runtime = "attached"` to routes (below) and a live check against Claude
Code (`docs/spikes/353-attached-claude-code.md`).

**Attaching.** The driver calls `busfactory_attach {label?, lineage?, model?, capacity?}`. The session needs `--control-attach`. The screen
logs `<client> wants to attach (pid, cwd), code 7Q2K`; the tool's answer does not carry it, so the user reads it off the screen. Only a typed
`/attach accept 7Q2K` at the busfactory keyboard attaches it (60 s, then nothing changed); `/attach deny` refuses. A client has
no way to send that line: `session_command` goes through the prompt's parser, which has no `/attach`. One driver holds a
session at a time.

**busfactory runs a stop on the agent.** `/attach stop <text>` queues one stop (10 minutes to answer). The agent pulls it
with `next_stop {wait_ms?}` (it asks the session every 3 s for up to 20 s) and gets it redacted and wrapped as data. It
carries the stop out in its own context and answers `stop_result {token, status, summary}` with `done`, `declined` or
`failed`. `/attach cancel` marks the stop cancelled (and queues an interrupt for the agent, below): Claude Code has no
documented push interrupt, and a result that arrives after a cancel, a timeout or a first answer is refused. If the agent goes
away the stop is `unavailable`. The answer carries the evidence: `dispatched` observed, `received` observed (the pull
answered), `started` and `tool_calls` unavailable, `summary` inferred (the driver said so), tokens and cost unavailable with
quality `unknown`, duration observed with quality `derived`. Every row it causes is tagged `mcp` and the status bar says
`mcp <client> attached`.

**Ack, tool calls and interrupt (#346).** Three more calls on the same pull leg, all behind `--allow attach`. `stop_ack {token}`
says the driver has begun the stop it pulled (once), so `started` becomes observed in the evidence. `stop_tool_call {token, name}`
reports one tool call by name (no arguments, no output): busfactory matches it to the stop by token and labels it `correlated`, never
`observed`, because it did not see the call. Names are redacted, cleaned and cut to 40 characters, 100 are kept and the count stops at
10,000. A stop with no reports says `unavailable`, not zero. `/attach cancel` on a stop the driver already pulled is now an interrupt:
nothing can push to the driver, so busfactory keeps it and the driver sees `{"interrupt": true}` once, as the answer to its next `stop_ack`
or `stop_tool_call`, and the server drops its in-flight mark. (`next_stop` is refused while the stop is in flight, so through `busfactory mcp` the interrupt travels on those two; a client that talks to the session directly sees it on `next_stop` too.) An interrupt the old client never saw is dropped when it detaches. A result after the cancel is still refused, and a driver
that never calls again is not stopped. That is as far as the pull leg goes; a real push is in `DEFERRED.md`.

**A route stop can name the attached session (#353).** In a route file a stop with `runtime = "attached"` is not
started as a run: the `route` tool hands its rendered prompt to the attached session, which pulls it with `next_stop`
and answers with `stop_result`, exactly like a stop queued with `/attach stop`. The stop's `driver` is only its name (the
key `{{stops.<driver>.summary}}` reads); the driver's tools, `requires` and `[approvals]` do not bound what the attached
session does, and its permission prompts stay with you in that session. The plan shows the stop (`route plan
--dry-run`: runtime `attached`, invocation `attached_session`, a note about permissions) and it is in the plan hash. A
route with such a stop starts nothing, and says why, when the session was not started with `--control-attach`, nobody
is attached, or a stop is already in flight. `busfactory run --route` and `route_run` refuse it too: they have no
attached session to give the stop to. The answer comes back wrapped as data and redacted, as a result always does; a
`declined` answer ends the stop as `denied`, `failed` as `failed`, and a deadline (10 minutes) or a driver that left as a
failed stop with the reason. Cancelling the route cancels the stop and queues the same interrupt. The stop is
one at a time like every stop here, and it carries the same `mcp` tag and audit lines as a keyboard-queued one.

**A pool of attached sessions (#479).** Every session the keyboard accepts is registered in a pool, by its client name, with the
directory it attached from, the model it declared and its capacity (#532, below), 1 when it declares none. The attach request takes
an optional `model` (`busfactory_attach {model}`): what the client says it runs on. The accept prompt shows it as declared by the
client, and it only routes stops (`attach_to = "model:opus"`), it never grants anything. A revoke, a disconnect or
`/attach control attach off` takes the session out of the pool.

**Several clients at once.** The control socket keeps every client that passes the uid and token checks connected, each on its own
connection (at most 32), so several attached sessions can be in the pool together. What stays one at a time is the controller
slot (#274): the first `session_send`, `session_command`, cancel, permission, transcript, capability change, tool or panel call
takes it, and it is freed when that client leaves or the keyboard revokes it. Attach, resume, the stop calls (`next_stop`,
`stop_result`, `stop_ack`, `stop_tool_call`), `session_status` and the capabilities read never take the slot. A second client
that tries to control gets the same refusal as before. The status bar shows who holds the slot, and `/attach list` shows the
controller and everyone connected. Each connection has its own lines a minute; the changes a minute stay one limit for the session.

**Names.** Everything is keyed by the client name, and two sessions started from the same config declare the same one, so
`busfactory mcp` takes `--client-name <name>` (or `BUSFACTORY_CLIENT_NAME`) to give each its own. A second connection under a name
that is already connected is refused, and the refusal names the flag.

A `route` call from the interactive session started with `--control-attach` runs a route with attached stops on the route scheduler.
The attached stops a batch starts (`[limits] max_parallel`) run side by side: each one queues in the pool, waits for a free
session that matches, and goes to it. Four parallel stops on two sessions run two at a time and the other two take the sessions
as they free up; with one session they run one after the other. The pool has a cap of its own, the same number as the run cap
(`max_concurrent_shifts`); attached stops and the runs the orchestrator starts are not counted together. A stop says which sessions it may use with `attach_to`, a glob over session
names (`attach_to = "workspace-*"`) or a model (`attach_to = "model:opus"`); the default is any attached session. A stop no
registered session matches fails at once rather than waiting for ever. `attach_to` is only valid on a stop with
`runtime = "attached"`, and it is in the plan and its hash. A session that drops mid-stop interrupts that stop: it goes back
to the queue and another session takes it, once. A second drop fails the stop, and a late answer from the session that dropped
is refused, so a stop is never held by two sessions. The cost and turn limits do not reach an attached stop (its session owns
those); `busfactory mcp`'s `route_run` still refuses a route with an attached stop.

**Start, watch, cancel and resume from the attached session (#531).** With `--allow attach-run` the attached driver has four more tools: `attached_route_run {name, input?}` starts a route whose stops all run on its own session, `attached_journey_status {journey?}` reads each stop's state, the stop it holds and the pool (read-only, and not counted as a change), `attached_journey_cancel {journey}` drops the stops not yet started and interrupts the one it holds (cancel is final: a cancelled run is never resumed), and `attached_journey_resume {journey_id, reconcile?}` carries on a run whose busfactory session went down, from its journal (`journey_id` is the `journal` of the status row; `reconcile` is a list of `{stop, applied}` saying for each stop that was in flight whether it took effect, and a run that is not answered for stops there and says which; a completed, failed or cancelled run is refused). They go down to the live session as one request each (`attached_route_run`, `attached_journey_status`, `attached_journey_cancel`, `attached_journey_resume`) and call the same run host as the keyboard's `/route run`, so the run is journaled and resumable. They need `--control-attach` and an accepted attachment, and answer `not attached` or `this session was not started with --control-attach` otherwise. A start, a cancel and a resume ask the user first like `route_run` does (retype the route name, or the session's id for a cancel or a resume), with no cost cap field since attached stops are not counted against the cap. While a stop is in flight on the attachment, a start and a resume are refused as `would loop`, here and again in the session; status and cancel are not, so the driver can still watch and stop a run mid-stop. `route_run` names its refusal of an attached route and points at `attached_route_run`. `attach-run` is the keyboard's to grant: a client cannot switch it on for itself. A start with a fingerprint (the form always sends one) goes straight to the leadless host of #530 with the route text, plan and input the session compared, and the answer carries the journey handle (`state: starting`). While a lead is running in the session, `attached_route_run` is refused, because the lead would read the route again; a lead that has ended does not count. `attached_journey_resume` does not go through a lead, so a running lead does not stop it. Without a fingerprint a start sends the same `Command::Route` the keyboard's `/route run` sends, and `journey` is null when a running lead took it. A route with a stop that is not attached is refused at once and nothing is sent, because the keyboard's command would hand it to the lead and its account. `attached_journey_status` lists the journeys of the host (`journey`, `route`, `state`, `journal`, the journal appearing once the run has one) with the attach queue and the pool. `/attach cancel` at the keyboard still cancels the stop in flight.

A route whose stops are all `runtime = "attached"` needs no lead and no account. With no lead running, `/route run` hands
the route to the `route` tool directly, and the run hangs under a synthetic root (no model, no account) instead of a lead's
run, so the route scheduler journals it and it can be resumed like any other. The same refusals hold: the session has to be started with
`--control-attach` and a client has to be accepted, or nothing starts. A route with even one stop that runs on busfactory still
needs a lead and is refused with "needs a lead ... nothing was started". The report goes to the session log when the run ends, and
the cost and turn caps do not reach the attached stops, as before.

Each such run has a handle (a journey id) so a caller can drive it: `RunRoute::run_without_lead(name, input, session) -> ShiftId` returns at once and the journey goes on in the background; `cancel_journey(run) -> bool` stops that journey's stops and interrupts the attached stop it holds, as `/attach cancel` does (false when the journey is not going); `leadless_journeys() -> Vec<LeadlessJourney>` lists every journey of the session, oldest first, as `{journey, route, state, journal}` where `state` is `running`, `completed`, `failed`, `cancelled`, or another route scheduler state, and `journal` is the route scheduler's run id once the journey has one; `resume_without_lead(journal, reconcile, session) -> Result<ShiftId, String>` carries a journey whose session went down on from its journal as a new handle, without running the stops that finished again; `reconcile` is a list of `(stop key, applied)` answers for the stop that was in flight (it may have happened), and a journey that ended for good (completed, failed or cancelled) is refused because the route scheduler does not carry those on. The handles are for this session only; the journal id outlives it.

A resume's grant belongs to that run and its journal id (#538): it is handed to the run `resume_without_lead` starts, not left in a slot shared by route name, so a plain `/route run` of the same route, or a second resume of another journal, never takes it. A start without a lead also leaves a pending resume grant from the command line where it is; only a start with a lead (the route tool) takes that one. Two resumes of the same journal are still stopped by the journal lock.

`/route run <name> <input>` (and `/route <name> <input>`) on a route whose every stop has `runtime = "attached"` is no longer refused for want of a lead or a provider account (#529): the parser reads the route's stops, and an all-attached one goes straight through as a `route` command, so a fresh install with only the built-in `fake` account gets past it. A route with even one other stop still needs a lead and an account. The parser does not check for an accepted attachment; the run host keeps refusing with "nothing was started" when the session has none.

The queue (each attached stop, its state, the session it is on, its attempts) is in the `session_status` answer as
`attached_queue` and in `/attach status` as `queue`; the run screen does not draw it, and `busfactory mcp` cannot start the run (`route_run`
refuses attached stops, the pool is started from the session side). The rows of finished stops are dropped when the next route with
attached stops starts.

**Capacity: one session, several stops (#532).** `busfactory_attach {capacity: N}` says how many stops the session holds at once, for instance by running each as a sub-driver. The accept prompt shows it (`capacity 5`), and when the config caps it lower it says so (`capacity 2, asked for 5, capped by the config`). The cap is `[control] attach_capacity_max` in the user config (16 without it); 0 is refused. Without `capacity` a session holds one stop, as before. `next_stop` still returns one stop per call: a session with capacity 3 calls it three times and gets three different stops, and each `stop_result` carries its own token and frees one slot. busfactory queues no more than N open stops (queued or pulled) for a session; the next waits for a slot, and `/attach stop` says `busy` when every slot is taken. `/attach cancel` ends the oldest open stop, so repeat it to cancel more. The run cap (`max_concurrent_shifts`) still bounds the attached stops running at once across all sessions.

**Fan-out through attached sessions.** Two things set how wide a route runs: the lanes the route scheduler starts (`[limits] max_parallel`, one when the route names none, so a ten-lane route runs lane by lane until you raise it) and the slots the attached sessions offer. A route with ten parallel attached lanes needs `max_parallel = 10` and either one session with `capacity: 10` or several that add up to it; `route plan` prints how many it needs against what is attached now and how many are short. A route with no connections runs its stops in sequence whatever the capacity. If you would rather keep capacity at 1, do the fan-out inside one stop: the stop's prompt tells the driver to split its own work into sub-drivers. busfactory then journals one stop, not the sub-drivers, and cannot cancel them one by one, which is why a capacity is the better way.

`busfactory route plan --dry-run` prints `attached sessions: needs N ... at its widest point, M attached now` (and says how
many are short) and puts `attached_sessions {needed, available}` in the JSON. `available` is how many stops the attached sessions can hold at once, the sum of their capacities (#532): the plan asks it over its control socket
(`--session <id>`, or the only live one; the status answer carries `attached_capacity` (and `attached_sessions`, how many sessions there are), and `/attach status` lists the pool's sessions), and `--attached-now N` overrides that. With no
live session it is not known. The width (`widest`) counts the attached stops that sit at the same depth of the connections, and `needed` is the smaller of
that and `max_parallel` (one when the route names none), because the run takes that many lanes at a time; the printed plan says both when they differ.
`needed` is part of the plan hash, so a plan saved before this change for a route with an attached stop no longer
matches (`route plan --locked` asks for a new plan).

**The driver controls busfactory.** Besides the #274 tools, `session_present {title, message?, columns?, rows?}` (with
`--allow present` and a session started with `--control-present`) shows plain, capped, redacted text on a panel over the
log, badged `[mcp <client>]`. It is not a screen: no live keys, no focus change, Esc closes it. The first panel of a client
waits for `/attach accept <code>` as well, and while the user has a screen or menu open or a field being edited the call is refused as busy (and, for a client that is already accepted, while text is on the prompt line: only the
pop-up for a first request does not wait for an empty prompt). Nothing in #274's refusals changes. To set up a route the driver uses
`route_validate` and `route_create` (`--allow write`), then `session_present` to show it; getting it into the live
session still means the user opening it (`/route list` stays the keyboard's).

**How a route's work is spread (#500).** `route_plan` and `execution_status` carry a `distribution` object, read off the plan (for a
run, the plan it was pinned to; only a run on the route scheduler has one). It is not part of `plan_hash`:

```json
{ "stops": 32,
  "drivers": { "explore": 13, "general": 2, "plan": 3, "search": 14 },
  "models": { "unset": 32 },
  "runtimes": { "busfactory": 32 },
  "widest_level": { "level": 1, "stops": 13, "at_once": 6, "capped_by": "max_parallel" },
  "leaves_unread": { "count": 1, "stops": ["sign-off"] },
  "critical_path": ["start", "lane01h", "lane01s", "join", "review", "report", "sign-off"],
  "attached_sessions": { "needed": 2, "attached": 1, "short_by": 1 } }
```

`models` counts the stop's own model, or its driver's, or `unset`. `widest_level` is the level (longest path from the entry over
sequence and route connections, never a loop or retry) with the most stops, and `at_once` how many of them run together: the smaller of its
width, `max_parallel` (one when the route names none) and `max_driver_shifts`; `capped_by` names the cap that bit, or is null. Native
drivers run inside their parent's stop and are on no level. A leaf nobody reads is a stop no other stop follows, reads or assigns
to. `attached_sessions` is null for a route with no attached stop; otherwise `needed` is the plan's (#479), `attached` how many
sessions the live session says are attached (null when this server has no session to ask) and `short_by` what is missing. The run caps of
this server (`max_concurrent_shifts` and the like) are not in it: they limit runs, not stops.

The same call also draws the route as a diagram in the screen's centre column, beside the panel: a box per stop, an arrow for each connection and, with `journey`, each stop's state followed from the journey's journal. `Esc` closes both, unless the call pinned the diagram (below).

`route_show_in_session {name, journey?, pin?}` (`--allow present`, and a session started with `--control-present`) puts the route on the
same read-only panel `session_present` uses, with the same redaction, accept and busy rules, and returns `{accepted, distribution}` so a client has the numbers as data. The
panel is a tree by `parent` with the columns stop, driver, model, runtime, isolation, `attach_to`, path (`*` marks the critical path)
and state. A fan-out of three lanes or more is collapsed to one row (`lane01h to lane13s: 26 stops, one runs per lane`: the heads, and
each stop that follows one alone). Under it a message gives the summary: stops per driver, model and runtime, the widest level, the leaves nobody reads and the
attached sessions needed against attached. With `run` (the id `execution_status` took, of a journey on the route scheduler and of that route) the panel is
of the plan the journey was pinned to, the lanes are not collapsed and the state column is `queued`, `held`, `running`, `done`, `failed` and the
rest, as `execution_status`'s `route_scheduler` object has them. A running stop on an attached session carries `session` in its row of `execution_status`'s `route_scheduler` (the session the pool placed it on, null when the pool does not list it), and the state column
reads `running on <session>`. The host a gate runs on is not reported by `execution_status`, so the panel says so. The Routes screen of the session (`/route show <name>`) puts the same summary and tree above the file. With `present` off the call is refused (`-32602`) and the refusal names the command that switches it on: `/mcp allow present`, typed at the keyboard (a client cannot switch panels on for itself).

`pin: true` (default `false`, so the call behaves as above) keeps the diagram on the main screen as a pinned pane. `Esc` closes the panel that came with it but not the pane, and neither does its client leaving. It stays until I type `/route unpin`, and its heading says so. A call without `pin` (or `/route show` from the keyboard) while a pane is pinned does not replace it: the diagram opens in the top half of the column, above the pane, and `Esc` or its client leaving closes only that one (#539). `/route unpin` removes the pane and leaves such a diagram on its own. A call with `pin: true` still replaces the pane. The pane follows a run I start, keeps the finished lanes visible after the run ends, and has two keys of its own: `F6` gives it `PgUp`, `PgDn` and `Ctrl+O` (and `Esc` takes the focus back), `F7` folds it to one line over the usual diagram. At a centre column narrower than 60 cells it is that one line anyway. `/route pin <name>` pins a route from the keyboard, with no panel. A client cannot send either command through `session_command` (the refusal names `route_show_in_session`); `pin` is its way. Every pair of text and background in the pane uses the theme's own tokens, so the WCAG AA numbers of the theme tables hold in both themes.

**Control session at runtime (#474).** The flags can change in the running session: `/attach control <attach|present|permission> <on|off>` (logged as `control <flag> <on|off> at the keyboard`, and what it sets wins over `--control-*`). A connect request (an attach or a first panel) opens a pop-up over the screen by default: the client, what it wants, the code, a field for it. Enter accepts, Esc refuses, and the pop-up takes the keys without touching the prompt line, so half a prompt stays as it was and gets the keys back. `/attach popup off` goes back to the typed `/attach accept <code>` (and a first panel then waits for an empty prompt line again). An accepted client stays accepted until busfactory exits. On accept busfactory mints 32 random bytes and keeps only a hash of them in memory, bound to the client name and the boot nonce of this process; the stdio process stores the token in `~/.local/state/busfactory/accept/<client>.token` (0600 in a 0700 directory, `BUSFACTORY_CLIENT_TOKEN_FILE` overrides) and shows it first, as a `resume`, whenever it reconnects. The token is compared in constant time and never printed or given to the driver. Another process that only reuses the name has no token and is asked. A restart changes the boot nonce, so everyone is asked again. `/attach list` shows the controller, who is connected and who is accepted; `/attach revoke <client>` drops the grant, the attachment and the panels, kills the token and closes the connection at once. The refusal for a second client names it: `refused: another client (probe) controls this session, one at a time; the user releases it at the busfactory keyboard with /attach revoke probe`. Session control calls (`session_send` and the like) are not behind the pop-up: they are gated by the socket token and the `--allow` flags as before.

**Keeping the switches across restarts (#516).** The user config (`~/.config/busfactory/config.toml`) has a `[control]` table, everything off by default:

```toml
[control]
present = false      # --control-present
attach = false       # --control-attach
permission = false   # --control-permission
mcp_allow = []       # what /mcp allow <cap> has on for every client; ["all"] is every capability, and any added later
```

`/attach control save` writes the three switches as they are now (a flag you started with counts), and `/mcp save` writes what the keyboard has allowed for every client (`mcp_allow = ["all"]` when `all` is on, so a later version's new capabilities are on from the start too, and the session log says so at start). Both are typed at the keyboard, print the file they wrote, and keep the rest of the file, comments included. There is no MCP tool for either, `session_command` refuses both lines, and nothing a client switched on for itself is saved. A start flag wins over a `false` in the file. A `/mcp deny` of something `--allow` gave is not saved. When the file switches anything on, the session log says so at start (`config.toml [control] switched on: ...`). Only the user file counts: a project's `.busfactory/settings.toml` with a `[control]` table is ignored with a warning, so a repository cannot open your session to clients. Saved switches do not accept anyone. An accept still lasts only as long as the process, so after a restart every client is asked again, and so is the lock off again.

**A panel lives as long as the connection of the client that put it up.** When the client disconnects, its panel goes and an attachment ends; an accepted client that comes back with its token gets its attachment and its panel rights back without being asked. A request that still waits for the keyboard when its client disconnects (a script that makes one call per process) is kept for two minutes (#492): the pop-up says the client left before you answered, Enter or `/attach accept <code>` still accepts it, and the client is attached or shown when it asks again under the same name. Asking again before the answer gets the same request and code, and the answer says how long it still waits (`expires_in`). Only a client that holds the claim gets it back: the first `pending` answer carries a random claim, the session keeps its hash, and `busfactory mcp` stores the claim 0600 next to the token file (`<token file>.claim`, never shown to the driver) and sends it with the next `busfactory_attach` or `session_present`. `busfactory mcp` keeps the claim and the token in files named after the client, so two `busfactory mcp` processes of one user under one name that share the state directory (two Claude Code sessions that both send `claude-code`, say) share the claim and token files and count as one client: either can pick up what the other left, and the pop-up then shows the pid and directory of the one that asked last, which is the one an accept attaches. The claim keeps out a process that does not share those files (another tool on the socket, another `BUSFACTORY_CLIENT_TOKEN_FILE`, a sandbox without the state directory): it is told busy while the request waits, and it is asked like a stranger (no token, no panel) when the keyboard accepted the first one in the meantime. Separate names are what separate two sessions: give each its own `--client-name`, as the Claude Code plugin does with `claude-<pid>`. An accepted grant whose token nobody collects within the same two minutes is dropped. Nobody answering in that time drops the request, and `/attach revoke <client>` drops it at once.

**No loops.** While a stop is in flight on a client, that client's `route_run`, `session_send`, `session_command` and a
second `next_stop` are refused with `would loop (stop <id> is in flight on this attachment)`, in this server and again in the
session. Every session has a lineage token and a stop carries it; `busfactory_attach {lineage}` from a session that echoes this
session's token, or any lineage as long as the bound (1), is refused. The echo is cooperative, the in-flight rule is not.

**Turn-end hook.** `examples/claude-code-attach/stop-hook.sh` is an example Stop hook that asks Claude Code to call
`next_stop` when a turn ends, bounded and off until you create a marker file. busfactory never installs it, and it never answers a
permission prompt or an elicitation. Channels (`--dangerously-load-development-channels`) are a later opt-in and are not here.

## The server of one live CLI (`--journey-link`, #800)

`busfactory mcp --journey-link <file>` is not the server of the other sections. Busfactory starts it as the one MCP server of a live Claude Code CLI (`--mcp-config` with `--strict-mcp-config`), and the file names that CLI's socket and token file and the depot tools its route asked for. It stands alone: it takes no `--allow`, `--session`, `--http` or any other flag, and it has no resources, no prompts and no capability to change.

| Tool | What it does |
|---|---|
| `journey_status` | this journey's stops and their states, and this CLI's own stop |
| `next_stop` | the task of this CLI again, for instance after a compaction; after the result it says there is nothing more |
| `stop_note` | one line of at most 200 characters for the tab |
| `gate_request {question}` | asks the person; the answer is the result, or the next prompt when it takes more than 60 seconds |
| `stop_result` with `completed` and `summary` | finishes the stop, summary at most 24 KiB; the first call counts |
| the depot tools that read | only with `mcp = ["depot_read"]` in the route's `[live]` table |
| `depot_submit` | only with `mcp = ["depot_submit"]` |

No tool takes a journey, a CLI or a route, and a call with an argument it does not list is `-32602`. Which CLI is asking comes from the connection: each CLI has its own socket in a private directory and its own random token in a 0600 file, the token is compared in constant time, the peer has to be this user, and it has to be a process below that CLI. A CLI that reads another one's token file still cannot use it. This keeps a misled model inside its journey; it is not a wall against a program that runs as you.

## Confirmation

`route_create`, `route_update` and `route_run` can stop and ask you before they do anything, and so can the four session tools that change a live session. This is a second check on top of the flags, not a replacement: a tool that is off is still not listed, whatever you answer.

* **When.** Every call goes through one gate, in this order: the session is asked what the keyboard changed, one snapshot of what is on is taken for the decision. The run checks again, and that second look can only refuse a tool that was switched off in between, never let one through. A tool that is off is always refused (`-32602`), also on the first call after `/mcp allow`. A tool that needs a person (below) can never come out of the gate as "no question needed", whatever the keyboard did, and a call made inside the process (no client to ask) gets the same answer as a client that cannot be asked. The question is put only when the tool is listed (its flag is on) and the client declared `elicitation` in form mode when it connected. A client that did not declare it is never asked, and the call goes on as it always did, because the flags are then the only gate. A client that did declare it and calls with no target the form could ask about (the argument is missing, empty, of the wrong type, or names a route or journey this server does not know) is refused: the call ends as an `isError` and nothing is written or started. A bare `elicitation: {}` counts as form mode.
* **What is asked.** A form with one field, the route name, which you have to retype exactly. For `session_send`, `session_command`, `session_cancel` and `session_permission` it is the last 8 characters of the live session's id (its random part), which the form shows. For `route_run`, `driver_run` and `journey_resume` it also holds `max_cost_usd`, with the smaller of `--max-cost-usd` and `limits.max_cost_usd` as its maximum. What you type there is the limit the run gets, or less if less is left of the cap. The text of the field is made from the route or driver: it names the headless Claude Code stops, which can go over by the whole stop, and the Codex and Gemini stops, which the number can't stop. When the route can't be read, or the driver may start routes itself, it says so for any such stop. Only `accept` with the exact name goes on. `decline`, `cancel`, a different name or a cost that is missing, not a number, 0, negative or over that maximum ends the call as an `isError` and nothing is written or started. The form never asks for a credential, and the answer is compared on the server.
* **How, per protocol.** A `2025-11-25` client gets an `elicitation/create` request in the middle of the call. A `2026-07-28` client gets an `input_required` result (multi round-trip requests, MRTR) carrying a `requestState`, and retries the same call with its answer. The `requestState` is sealed with an HMAC under a key made when the process starts and never stored. It is bound to the tool, the exact arguments and the client, it is good once for 10 minutes, and a state that was edited, expired, replayed or taken from another client is one `isError`.
* **Turning it off.** `busfactory mcp --confirm never` skips the form, for scripted use where nobody is there to answer. The flags stay the only gate. The default is `--confirm elicit`.
* **Tools that need a person.** A table row says so with `person`, and a test fails when a mutating depot row does not state it either way. The rows that have it are `depot_restart`, `depot_backup_restore`, `depot_failover`, `depot_state_move`, `depot_cache_drop`, `depot_lab_host`, `depot_guard_update`, `depot_yard_maintain`, `depot_bus_check_out`, `depot_disk_probe`, `depot_setup_apply` and `extension_enable`. They are never run for a client that did not declare `elicitation`: the answer is an `isError` that says so, with a `confirm/refused` line in the audit log, and nothing is done. Only a person who starts the server with `--confirm never` gets them unasked. Everything else that changes something keeps the rule above. What still runs for a client that cannot be asked: the route and session tools, the 18 command tools, the other 4 extension tools, `depot_cancel`, `depot_retry`, `depot_bus_check_in`, `depot_bus_role`, `depot_reload`, `depot_audit`, `depot_tune`, `depot_backup_status`, `depot_backup_drill`, `depot_setup_plan`, `depot_setup_verify`, `depot_submit`, `depot_fetch_parcel`, the capability tools and the read tools.
* **What a form shows, and what runs.** Every form is rendered from one plan that the server resolves first, and every value in it goes through one renderer that quotes it and prints control, ANSI, bidi, line and paragraph separators, soft hyphen, word joiner and tag characters as `\u{..}` escapes, so text in it cannot pass as the server's own sentence. The plan holds resolved things only: real paths (links followed, a new directory by its nearest existing parent), the node id and host name a bus label stands for, the image and the exact docker command of a guard update (and whether the image is a tag, which can move, or a digest), the backup of a restore or a failover with the digest of its manifest and when it was taken, the text of an inventory, the probed hosts, the registry version and digest, and a digest of every file a driver eval, a driver import, a skill import or a route install reads or runs. The answer is bound to that plan, not only to the arguments: on `2026-07-28` the sealed state is bound to the plan's fingerprint, and the retry plans again and refuses when it differs; on `2025-11-25` the server plans again after the answer and refuses when it differs. That refusal says the call changed since you approved, and nothing is written or started. A form that cannot be built (an extension that is not in the registry, a guard image that cannot be resolved, an inventory that does not read, a bus that is not in the fleet) is never shown, so it cannot be approved. What the run still looks up after the yes, and why that cannot change what was approved, is the table below, and a test fails when an asking tool is missing from it or the table names one that does not ask. Two things the table says in plain words: the run tools (`route_run`, `driver_run`, `journey_resume`, `driver_eval`, and the attached starts) load the route, drivers and saved input once, compare them and run that value, so what was approved is the files as they were, while a start from the keyboard of a session reads by name when you press the key, and a window of its own stays between the plan after the yes and the run itself (a path swapped after it was resolved, for instance), which no check on this side closes.

<!-- after-the-yes:start -->
| Tools | Bound into the plan | Still looked up after the yes | Why that cannot change what was approved |
|---|---|---|---|
| `route_create`, `route_update` | the route name and every argument | nothing | what is written is in the arguments, which the plan holds |
| `route_run`, `driver_run`, `journey_resume` | what the child itself works out when asked with the same arguments and `--plan`: the lead and every stop's driver as it resolves after trust has stripped hooks and `done_when` from untrusted directories, the file each is defined in or the word built in, its model and cost cap, its own `done_when` and hooks with their commands, each stop's gate, the route file and where it was found, every driver that can be found (a lead can call any of them), the config text and its `[hooks]` (the plan key is `config_hooks`), and for a resume the saved input of the journey; all of it as one fingerprint | nothing on the start path: the run is the same command with `--expect <fingerprint>`, which loads all of that once into one value, compares the fingerprint of that value, and runs from that same value. Drivers keep their real scope and path, so a saved journey's plan hash still holds. A journey is pinned to the plan it was compared with, and the host refuses it if the plan on disk moved | the files above cannot change what runs once they are loaded. What a run uses and does not freeze is the list below |
| `attached_route_run`, `attached_journey_resume` | what the live session itself reports for the call: the route it read, where, a digest of its text, and for a resume the plan hash and input of the journal, as one fingerprint. A session that does not know the question is refused with one sentence | the session compares that fingerprint with what it holds when the start request arrives, refuses when it moved, and starts from the route it compared (and, for a resume, the plan of the journal it compared) | nothing on that path: the compare and the start are one call, and the start takes the route text, the plan and the saved input it compared as arguments, so nothing is kept for another start to take. While a lead runs in the session, `attached_route_run` is refused before the question and again at the start, because the lead would read the route file again |
| `attached_journey_cancel` | the name of the journey and every argument | the journey by that name | nothing to run: cancelling a journey runs no file |
| `session_send`, `session_command`, `session_cancel`, `session_permission` | the last 8 characters of the live session id and every argument | the live session by its id | a different session has a different id, and the plan holds the id |
| `driver_eval` | what the child itself works out when asked with `busfactory driver eval <name> --plan`: the driver as it resolves after trust has stripped hooks and `done_when` from untrusted directories, the file it is defined in or the word built in, its model, its own `done_when` and hooks, every other driver that can be found, the cases with their `done_when` and script text, and the config text with its `[hooks]`; all of it as one fingerprint | nothing: the run is `driver eval <name> --expect <fingerprint>`, which loads the config, every driver that can be found, the cases and their scripts once, compares the fingerprint of that value, and runs every case from it: each case's child gets the loaded value on its standard input from a file that is unlinked before the child starts (a kill leaves nothing behind, and files older than an hour are swept at the start of an eval) and does not read those files again; what it uses and does not freeze is the list below | a file, the config, a trust setting or a driver of another scope that changes after the question changes the fingerprint, so the retry is refused |
| `driver_import`, `skill_import`, `route_install` | the real path of the input, taken relative to the project exactly as the command resolves it, and a digest of every file under it | the same files | an input swapped after the question changes the digest, so the retry is refused |
| `route_pack`, `route_manifest`, `route_export`, `driver_new`, `config_init`, `project_init`, `transfer_create`, `logbook_new`, `logbook_update`, `memory_add`, `memory_index`, `session_prune`, `extensions_test` | every argument | the routes, notes and files they name are read when they run | not bound: they work on what is there when they run. None of them runs a command out of a file |
| `config_edit` | the key and the value | the config file as it is when it runs | the change is the key and the value, which the plan holds |
| `depot_restart` | the reason | always the container `depot-coordinator` on this machine; the config only picks where the reason is recorded | not bound: the config is read when it runs, and it cannot change which container is restarted |
| `depot_state_move`, `depot_backup_restore` | the real paths (every link followed, a new directory by its nearest existing parent); for a state move also the real path of the state directory the config names now, for a restore the backup and the digest of its manifest | nothing: the run takes those values, refuses a manifest that is not the shown one, and refuses a state move when the config names another state directory | a link moved, a backup replaced or the config pointed elsewhere after the question changes the plan or is refused as changed since you approved |
| `depot_failover` | the backup (chosen when the form was made, never the newest at run time), its manifest digest and when it was taken, and every argument | nothing: it runs the backup it names, after comparing its manifest digest. The config has to load, but no step comes from it | a newer backup after the question changes the plan and the retry is refused |
| `depot_lab_host` | the text of the inventory, the commands it would run and the real path | nothing: it runs the text that was shown, never the file again | an inventory edited after the question changes the plan |
| `depot_disk_probe` | the real path of every volume and the docker command for each | nothing: the run takes the real paths. The file named by iscsi_config is read when it runs, and so is the depot config | a link moved after the question changes the plan |
| `depot_setup_apply` | the hosts and what probing them answered, with the steps worked out from it | nothing: it applies the probed reports, it does not probe again | a host that answers differently at the yes makes another plan, so the retry is refused |
| `depot_yard_maintain`, `depot_bus_check_out` | the node id and the host name the label resolved to | nothing: the run names the host name that was shown. A check out takes the names it goes by (the label given and the host name) out of fleet.expected_buses when they are listed; the form names them and the reply always carries expected_buses_removed with every name that was removed | a label moved to another node after the question changes the plan |
| `depot_cache_drop` | the key or pull request, or the node the forget_bus name or id resolved to (a name that is not in the fleet now is shown as such and forgotten as given) | the cache key is looked up by the coordinator | the key is what was approved; a forgotten bus is the shown node |
| `depot_guard_update` | the image and the exact docker command, and whether the image is a tag or a digest | nothing: it runs the command that was shown | a tag can point at another image by the time it is pulled; the form says so when the image is a tag |
| `extension_install`, `extension_update` | the extension id and the version and digest the registry gave | nothing: the run installs that version | a registry that moved on makes the retry refuse |
| `extension_remove`, `extension_rollback`, `extension_enable` | the id, and for enable its digest | the installed extension by its id | enable is bound by the digest, and the others act on the id that was shown |
<!-- after-the-yes:end -->

Tools that start a child and have the server work out the form while the child works out the run:

* `driver_eval` is the one that asks the child for the plan and hands it back (`--expect`), so the question and the run cannot differ.
* `route_run`, `driver_run` and `journey_resume` use the same mechanism as `driver_eval`: the child works out the plan with `--plan`, the form shows it, and the run gets `--expect`. A trust grant, an edit, a driver of higher precedence or a config change after the question refuses the run and starts nothing. Everything a start loads (config, settings, trust, the route text, every driver with its real scope and path, a journey's saved input, the script) is read once into one value, the fingerprint is computed from that value and the run gets that same value, so a stop never resolves a driver or reads a route on its own later. Drivers are not handed on the command line any more, which is why a saved journey keeps its plan hash and `journey_resume` resumes it. `expect` is not an argument: a client that sends it is refused. A route or driver that this server does not list (a driver only in `config.toml`'s `extra_dirs` for `driver_run`, a route whose stop names one) is refused before the question.
* `attached_route_run` and `attached_journey_resume` start nothing in a child: the live session answers an `attached_plan` question with its plan and a fingerprint, the form shows it, and the start request carries that fingerprint (a client cannot send `expect` itself). The session compares it with what it holds when the request arrives, refuses when it moved, and starts from the value it compared, passed to that start as an argument. With a lead running in the session `attached_route_run` is refused.
* A start from the keyboard of an interactive session (the TUI) is not frozen: it reads what it needs when you press the key, and its drivers reload when their files change.
* What a run uses that is not frozen and not in the fingerprint, and that each form says in one sentence. A change after the question can change what these do. A test keeps this list and the forms' list the same, in both directions:
  * the scripts a gate calls: the gate text is in the plan, the file it names is read when it runs.
  * the scripts a hook calls: the command of a hook is shown, what that command runs is not.
  * skills: read when a run uses one.
  * project rules (BUSFACTORY.md, AGENTS.md): read when a run starts a turn.
  * a driver's memory: read and written by the run.
  * the environment variables: the run's own process environment.
  * the approvals file and the journal files of a journey that is running: the run reads and writes them.
  * the extension policy file: read when an extension tool runs.
* The command tools (`route_pack`, `route_manifest`, `route_export`, `driver_new`, `config_init`, `project_init`, `transfer_create`, `logbook_*`, `memory_*`, `session_prune`, `extensions_test`) show the arguments and read what they name when they run; `driver_import`, `skill_import` and `route_install` also show a digest of what they read.
* The extension tools check the registry entry and the package digest in the server and the child installs exactly that package (`extension_enable` takes the digest as an argument), so the child looks up nothing the form did not show.
* Every child the server starts gets the server's own `--config` (or `BUSFACTORY_CONFIG`) when one is set, so the form and the run read the same config. With `--depot`, `--config` names the depot config and is not handed on.

* **Who answers.** A client that declared `elicitation` can answer its own form: an agent that wants a tool to run can fill in the retyped name itself, and the server cannot tell a person from a client that answers for itself. The audit line `confirm/answered` records that the answer came from the client, never from the keyboard. So the form is a guard against mistakes and against text that misleads, not a lock against the client. The lock that holds is the capability a person gave at the keyboard. A client cannot switch on `depot-control`, `depot-setup` or `tools` for itself (it can for `run`, `write`, `gates` and the session tools, see Capabilities). Give these sparingly: `depot-control` (restart, state move, backup restore, failover, lab host, disk probe), `depot-setup` (runs ssh and installs on hosts), `tools` (extensions: an enabled extension lets the host run its program), `run` and `write`. A server that must not be driven by an agent is one where those are not switched on.

Each ask, each answer and each refusal leaves a `confirm/ask`, `confirm/answered` or `confirm/refused` line in the audit log.

Relaying a run's own permission prompts to the client through the same mechanism was considered and is a recorded no-go (E12 in `DECISIONS.md`): a run stays on `dont_ask`, and a tool call that would ask is denied. There is no flag for it.

## Resources

`resources/list` returns three and `resources/templates/list` one. With `--allow run` the templates become three and the list also holds one entry per run this process started. Nothing else under `busfactory://` exists: a uri outside this table, a route that is not there and a name with a path in it (`../x`, `%2e%2e`) are all `-32602`. No resource reaches config, accounts or sessions on disk.

| URI | Mime type | Body |
|---|---|---|
| `busfactory://routes` | `application/json` | the `route_list` result |
| `busfactory://routes/{scope}/{name}` | `application/toml` | the route file, redacted |
| `busfactory://schema/route` | `application/schema+json` | `crates/busfactory-mcp/schemas/route/v1.json`, byte for byte |
| `busfactory://drivers` | `application/json` | the `driver_list` result |
| `busfactory://executions/{execution}` (`--allow run`) | `application/json` | the `execution_status` body without `tail` |
| `busfactory://executions/{execution}/log` (`--allow run`) | `text/plain` | the redacted output of the run, see below |

`{execution}` is the handle `route_run` returned (`execution-` and a ulid). Only handles this process gave out are readable: the id of a session directory on disk, a handle from an earlier server process and a made-up one are all `-32602`, and so is any `busfactory://runs/...` uri when the server was started without `--allow run`.

The log starts with a line saying it is a run's output, from other drivers and from commands, to be treated as data. After that comes everything the run printed (its stream, its stderr, the report's summary last once it has ended), through the redactor and with busfactory's own markers escaped. The server keeps the last 256 KiB of it. A log longer than `limits.result_max_bytes` (32 KiB) is cut to its last 32 KiB, which keeps the report's ending, under a `(cut at N of M bytes, the start of the log is left out)` line.

There are no subscriptions. A client that wants to follow a run polls `execution_status` with `wait_ms`, which returns on any change, or re-reads the resources.

## Prompts

| Prompt | Arguments | For |
|---|---|---|
| `author_route` | `goal`, `scope?` | writing a new route: the format, every driver of the roster, the four shipped examples as fenced TOML marked as data, and the house rules; it ends by asking the model to call `route_validate` before `route_create` |
| `review_route` | `name`, `scope?` | looking for summaries nobody reads, gates that cannot block and `on_fail` in the wrong place; the file and the validator's findings are embedded as data |
| `explain_execution` | `execution` | explaining a run; points the model at `execution_status` and the two run resources, and says "runs are not enabled on this server" without `--allow run` |

## Coverage map

Every `busfactory` command (each one with no subcommand of its own) has one row, and each row holds exactly one decision: the MCP tool that covers it with the capability it needs, the reason it is left out on purpose, or the issue of EPIC J (#475) that will cover it. The sibling tasks link to the rows they fill: #472 (read-only tools), #473 (tools that change things), #477 (tools and extensions on a running session), #478 (sessions that are already open) and #480 (resume). `docs/MCP.md` is the only list, and `crates/busfactory/tests/j470_coverage_map.rs` walks `busfactory --help` recursively and fails when a command has no row here, or a row names a command that is gone, so a new subcommand cannot ship without a decision. It also lists the tools the server offers (every `--allow` value on, without `--depot`) and fails when a tool a row names is not one of them, when a listed tool is named nowhere, or when a "Planned in" cell names an issue this paragraph does not. The rows planned in a sibling task stay that way until that task's own PR fills them.

| Command | MCP tool | Capability | Left out because | Planned in |
|---|---|---|---|---|
| `run` | `driver_run` | `run` | - | - |
| `init` | `project_init` | `project-init` | - | - |
| `doctor` | `doctor` | `default` (read-only) | - | - |
| `version` | `version` | `default` (read-only) | - | - |
| `completions` | - | - | only makes sense in a shell, which a client does not have | - |
| `mcp` | - | - | this is the server itself | - |
| `depot` | - | - | the queue's own client with its own parser; `mcp --depot` serves the same actions as the depot tools (see depot) | - |
| `config path` | `config_path` | `default` (read-only) | - | - |
| `config show` | `config_show` | `default` (read-only) | - | - |
| `config validate` | `config_validate` | `default` (read-only) | - | - |
| `config init` | `config_init` | `config-init` | - | - |
| `config edit` | `config_edit` | `config-edit` | - | - |
| `timetable print` | `timetable_print` | `default` (read-only) | - | - |
| `transfer list` | `transfer_list` | `default` (read-only) | - | - |
| `transfer show` | `transfer_show` | `default` (read-only) | - | - |
| `transfer create` | `transfer_create` | `transfer-create` | - | - |
| `logbook show` | `logbook_show` | `default` (read-only) | - | - |
| `logbook new` | `logbook_new` | `logbook-new` | - | - |
| `logbook update` | `logbook_update` | `logbook-update` | - | - |
| `memory recall` | `memory_recall` | `default` (read-only) | - | - |
| `memory add` | `memory_add` | `memory-add` | - | - |
| `memory index` | `memory_index` | `memory-index` | - | - |
| `driver list` | `driver_list` | `default` (read-only) | - | - |
| `driver show` | `driver_show` | `default` (read-only) | - | - |
| `driver where` | `driver_where` | `default` (read-only) | - | - |
| `driver stats` | `driver_stats` | `default` (read-only) | - | - |
| `driver validate` | `driver_validate` | `default` (read-only) | - | - |
| `driver new` | `driver_new` | `driver-new` | - | - |
| `driver import` | `driver_import` | `driver-import` | - | - |
| `driver eval` | `driver_eval` | `driver-eval` | - | - |
| `skill list` | `skill_list` | `default` (read-only) | - | - |
| `skill show` | `skill_show` | `default` (read-only) | - | - |
| `skill validate` | `skill_validate` | `default` (read-only) | - | - |
| `skill import` | `skill_import` | `skill-import` | - | - |
| `account add` | - | - | takes a key, and no key crosses MCP in either direction | - |
| `account list` | `account_list` | `default` (read-only) | - | - |
| `account show` | - | - | resolves a credential, so it stays at the keyboard | - |
| `account test` | - | - | spends the account's key against the provider, so it stays at the keyboard | - |
| `account remove` | - | - | credential state is changed by a person, not a client | - |
| `account enable` | - | - | credential state is changed by a person, not a client | - |
| `account disable` | - | - | credential state is changed by a person, not a client | - |
| `account revoke` | - | - | forgets a key, and no key crosses MCP | - |
| `session list` | `saved_session_list` | `default` (read-only) | - | - |
| `session show` | `saved_session_show` | `default` (read-only) | - | - |
| `session export` | `saved_session_export` | `session-transcript` | - | - |
| `session log` | `saved_session_log` | `default` (read-only) | - | - |
| `session replay` | `saved_session_replay` | `default` (read-only) | - | - |
| `session resume` | `saved_session_resume` | `default` (read-only) | - | - |
| `session prune` | `session_prune` | `session-prune` | - | - |
| `route list` | `route_list` | `default` (read-only) | - | - |
| `route show` | `route_get` | `default` (read-only) | - | - |
| `route validate` | `route_validate` | `default` (read-only) | - | - |
| `route plan` | `route_plan` | `default` (read-only) | - | - |
| `route run` | `route_run` | `--allow run` | - | - |
| `route resume` | `journey_resume` | `--allow run` | - | - |
| `route approve` | - | - | the approval of a route with live stops is given at a keyboard only, so no client can give it | - |
| `route ps` | - | - | lists the journeys running in the terminals of this user, which only that user at a keyboard needs | - |
| `route stop` | - | - | stops a journey that another busfactory process owns, which is the keyboard's to do | - |
| `route pack` | `route_pack` | `route-pack` | - | - |
| `route install` | `route_install` | `route-install` | - | - |
| `route diff` | `route_diff` | `route-diff` | - | - |
| `route manifest` | `route_manifest` | `route-manifest` | - | - |
| `route export` | `route_export` | `route-export` | - | - |
| `runs list` | `recorded_runs_list` | `default` (read-only) | - | - |
| `runs inspect` | `recorded_runs_inspect` | `default` (read-only) | - | - |
| `runs replay` | `recorded_runs_replay` | `default` (read-only) | - | - |
| `runs compare` | `recorded_runs_compare` | `default` (read-only) | - | - |
| `runs repro` | `recorded_runs_repro` | `default` (read-only) | - | - |
| `runs rerun` | `recorded_runs_rerun` | `default` (read-only) | - | - |
| `sessions list` | - | - | asks the `claude` binary for its sessions, which starts a process (the live ones are `session_list` under `--allow session-list`) | - |
| `sessions tap` | - | - | a long-lived stream into the terminal, not a request and an answer | - |
| `sessions send` | - | - | types text into another session's prompt, and only a person confirms the exact text at the keyboard | - |
| `sessions hooks install` | - | - | edits the person's Claude Code settings file, and only after they read the diff and say yes at the keyboard | - |
| `sessions hooks uninstall` | - | - | edits the person's Claude Code settings file, and only after they read the diff and say yes at the keyboard | - |
| `sessions allow-transcripts` | - | - | a consent switch, so a person flips it at the keyboard | - |
| `sessions fork` | - | - | starts a new session from the history of one that is open, which is a model run the caps do not count, so a person does it at the keyboard | - |
| `extensions search` | `extension_search` | `tools` | - | - |
| `extensions install` | `extension_install` | `tools` | - | - |
| `extensions verify` | `extension_verify` | `tools` | - | - |
| `extensions update` | `extension_update` | `tools` | - | - |
| `extensions list` | `extension_list` | `tools` | - | - |
| `extensions enable` | `extension_enable` | `tools` | - | - |
| `extensions disable` | `extension_disable` | `tools` | - | - |
| `extensions pin` | `extension_pin` | `tools` | - | - |
| `extensions unpin` | `extension_unpin` | `tools` | - | - |
| `extensions rollback` | `extension_rollback` | `tools` | - | - |
| `extensions remove` | `extension_remove` | `tools` | - | - |
| `extensions test` | `extensions_test` | `extensions-test` | - | - |
| `extensions publish` | `extension_publish` | `tools` | - | - |

The live-session tools (`session_list`, `session_send` and the rest, see Live sessions) work on sessions of a running terminal and have no command of their own, so they are not rows in this table. They, `route_create` and `route_update` (`--allow write`), and the other tools no command stands behind are in the second table below. `demo` is hidden from `--help` and is not listed.

### Tools with no command of their own

These are listed by the server and no single `busfactory` command stands behind them, so they have no row above. The test checks that every tool the server lists is named in one of the two tables.

| Tool | Capability | What it is for |
|---|---|---|
| `route_explain` | `default` (read-only) | what a route does, stop by stop |
| `route_dry_run` | `default` (read-only) | a draft's plan, without writing it |
| `route_create` | `--allow write` | a new route file |
| `route_update` | `--allow write` | replacing a route file |
| `driver_run` | `--allow run` | starts one driver |
| `execution_status` | `--allow run` | the state of a run this server started |
| `execution_cancel` | `--allow run` | cancels a run this server started |
| `session_list` | `--allow session-list` | the live sessions a client can reach |
| `capability_list` | `default` (read-only) | every capability, whether it is on for the client, and the tools it can call now (`capability_allow` and `capability_deny` are listed only while a live session has accepted the client, so they are described in the capabilities section and not here) |
| `session_status` | `--allow session-status` | one live session's lead, cards and open prompts |
| `session_send` | `--allow session-send` | a prompt to the live session's lead |
| `session_command` | `--allow session-command` | a slash command line in the live session |
| `session_cancel` | `--allow session-cancel` | cancels a run of the live session |
| `session_transcript` | `--allow session-transcript` | a run's transcript |
| `session_permission` | `--allow permission` | answers the session's permission prompt |
| `session_present` | `--allow present` | a read-only panel on the session's screen |
| `route_show_in_session` | `--allow present` | a route, or a live journey of one, as a tree with its distribution on a read-only panel; `pin` keeps it on the main screen |
| `busfactory_attach` | `--allow attach` | asks to attach a driver session to the live one |
| `tool_add` | `--allow tools` | adds a CLI tool to the live session, held at ask until `/tool allow` at the keyboard |
| `tool_list` | `--allow tools` | the tools of the live session and whether the keyboard allowed each |
| `tool_remove` | `--allow tools` | removes a tool from the live session |
| `next_stop` | `--allow attach` | the next stop the live session queued |
| `stop_ack` | `--allow attach` | says the stop has begun |
| `stop_result` | `--allow attach` | answers the stop |
| `stop_tool_call` | `--allow attach` | reports one tool call made for the stop |
| `attached_route_run` | `--allow attach-run` | starts a route whose stops run on the attached session (asks first) |
| `attached_journey_status` | `--allow attach-run` | each stop's state of an attached journey, and the pool; read-only |
| `attached_journey_cancel` | `--allow attach-run` | cancels an attached journey (asks first) |
| `attached_journey_resume` | `--allow attach-run` | carries on an attached journey from its journal (asks first) |

## Limits and the audit log

* At most 60 tool calls a minute per process, and within that 10 writes and 5 run starts. Past that the call is an `isError` result saying how many seconds to wait. A call that is refused does not spend a call.
* Arguments are capped at 256 KiB. Resource reads and prompt gets are audited but do not use the tool-call budget.
* Every call leaves one line in `~/.local/state/busfactory/logs/mcp/<ulid>.jsonl` (one file per process, mode 0600): `{t, client:{name, version}, addr, method, tool, run, args, ok, ms}` (`run` is the run handle on the run tools; a session tool adds `via: "mcp"` and `session`). The first line is `server/start` with the flags. Arguments are redacted and cut at 4 KiB. A resource read has `method: "resources/read"` and the uri as its argument, a prompt `method: "prompts/get"`.
* Nothing that came out of a file, a driver definition or an argument reaches a client, the audit file or stderr without going through the redactor. stdout carries JSON-RPC and nothing else.

## What is not in this release

`drivers.extra_dirs` on the roster of the write and run tools, and resource subscriptions for runs.

Relaying a run's permission prompts to the client is a recorded no-go, not a gap to fill later by flag. See Confirmation and E12 in `DECISIONS.md`: runs stay on `dont_ask` and anything that would prompt is denied.

## busfactory as its own client: the route author

The TUI's `/route new <goal>` has the built-in `route-author` driver draft a route for the goal, and it does that through `busfactory mcp` over stdio. When a terminal session starts (or `--driver route-author` is used) and your config has no `[mcp.busfactory]` table, the binary adds one in memory: `command` is this program's own path (`std::env::current_exe()`, resolved through symlinks), `args = ["mcp"]`, no `--allow`, and the usual scrubbed environment. So the child is the read-only server of this page: the author can list and read routes, list the drivers, validate a draft against them and dry-run a saved route, and it cannot write or run anything. Its tool list has no `route_create`, and the audit file of the child shows `write`, `gates` and `run` all false at `server/start`.

Only the author is offered those tools: every other driver gets a deny for `mcp:busfactory:*`, so the lead does not see them. The usual client rules apply, which means every call asks in the permission modal and `a` (always, for this tool) makes the author quiet after the first. What the server answers is wrapped as data. If you have your own `[mcp.busfactory]` table it is used as it is and the binary adds nothing; `busfactory doctor` shows which one the author will use, and whether the binary's own path resolves.

`/route new --write <goal>` and `/route edit <name> <change>` are how the author is allowed to save, and they are per command: nothing stays on afterwards, and there is no config key for it (see G8 in `DECISIONS.md`). They start a second child, `busfactory mcp --allow write` (and no `--allow gates`, no `--allow run`), registered as the server `busfactory-write` and offered to that one author run in place of the read-only child, so `route_create` and `route_update` exist for the author only then. Every call of either asks in the permission modal, which shows `create review (project), 4 stops, no gate` or `update review, revision ab12cd34...`; `y` writes, `n` denies and the author sees the denial as data, and "always" is not offered (pre-approved patterns and a stray `a` do not skip the question either). `edit` tells the author to read the file with `route_get` first and pass that revision to `route_update`, so a file you changed in between is the server's conflict error and not an overwrite. A draft with a `gate` is refused by the server, and the author is told to leave gates to you. The TUI logs one line when a write lands: `route review written by route-author`.

The author's result is a fenced `toml` block. The lead gets it as data like any child's report, and the last block that validates against your drivers is kept as the draft that `/route save <name>` writes.

## depot (`--depot`)

`busfactory mcp --depot` adds the tools of the local build and test queue (#409) to the server. `--depot` is the opt-in for submitting: `depot_submit` sends the workspace to the fleet and runs a command there. `depot_cancel` and `depot_retry` are only listed with `--allow depot-control` on top, because they reach any passenger your token owns, the ones you started yourself included, and `acknowledge_unknown` is an answer the model would be giving for you. Without the flag, cancel with `busfactory depot cancel <passenger>`. They talk to the fleet through the same client the command line uses, so a passenger submitted in one shows up in the other. With the flag, `--config` names the depot config rather than the busfactory one (without it: `$DEPOT_CONFIG`, then `<config home>/depot/config.toml`), and the server is stdio only (`--http` is refused).

```json
{"mcpServers": {"depot": {"command": "busfactory", "args": ["mcp", "--depot"], "env": {"DEPOT_CONFIG": "/path/to/client.toml"}}}}
```

The shell route and the MCP route reach the same fleet and the same table. A driver that can only run shell commands calls `busfactory depot run --register` (or `submit --register`), which submits through the same client and then tells the open session about the passenger (see [depot/DRIVERS.md](depot/DRIVERS.md#when-a-busfactory-session-is-open)). A passenger from either route is in `depot_passengers` and `busfactory depot passengers` alike.

The depot config needs `client.url` and `client.token_file`, the same as the command line; without a token the server cannot make its client. On a terminal it exits with the message. Anywhere else (a client that started it) it starts without the depot tools, puts the reason (the config path and what is missing, such as `client.token_file`) in the `instructions` of the `initialize` answer, and refuses each `depot_*` call with the same sentence (#493). A coordinator that cannot be reached answers `coordinator_unavailable` on each call, and nothing runs locally instead. `depot_submit` packs and uploads the workspace the way `busfactory depot submit` does, secret patterns left out.

| Tool | Takes | Gives |
|---|---|---|
| `depot_submit` | `workspace`, `argv`; `profile`, or `cpu` and `memory`; `disk`; `cwd`, `image`, `platform` (`amd64` or `arm64`; left out, the job runs on either arch unless its profile, a GPU or its image pins it, so an arch-specific build has to pass it), `timeout`, `queue_timeout`, `parcels`, `required_parcels`, `idempotency_key`, `project`, `driver` | `ticket_id`, `attempt_id`, `state`, `luggage`, `idempotency_key`, `deduplicated`, `note` (one line, when the image has no partner for the other arch or the coordinator is older and the job was pinned) |
| `depot_status` | `ticket_id` | the passenger: state, reason, trip, bus, request, timestamps, outcome |
| `depot_passengers` | `state`, `project`, `driver`, `cursor`, `limit` (20, up to 100) | a page of passengers, newest first |
| `depot_wait` | `ticket_id`, `timeout_ms` (15000, up to 30000) | the passenger and `terminal` |
| `depot_logs` | `ticket_id`, `cursor`, `max_bytes` (16 KiB, up to 64 KiB) | `chunks`, `next_cursor`, `eof`, `truncated` |
| `depot_cancel` (`--allow depot-control`) | `ticket_id` | the cancellation state |
| `depot_retry` (`--allow depot-control`) | `ticket_id`, `acknowledge_unknown` | the new trip |
| `depot_buses` | `eligible_only`, `arch` | capacity, declared seat reservations, availability and its reason, the host label, when seen |
| `depot_cache_list` | | `keys` (pull request, state, generation, busy, copies per node with size), `leftovers`, `over_budget` (the last two for operators), `idle_days`, `max_bytes_per_bus` |
| `depot_queue` | | `queued`, `outstanding`, the limits, the oldest wait per profile, why the head waits, and a `warning` when the queue is longer than the fleet can start in time |
| `depot_parcels` | `ticket_id` | ids, names, sizes, sha256 |
| `depot_fetch_parcel` | `ticket_id`, `parcel_id`, `destination` | the saved `path` and its checked sha256 |
| `depot_cache_status` | `key` | the same JSON as `busfactory depot cache status <key> --json`: the one key, `not_found` when nothing is held for it |
| `depot_yard_maintain` (`--allow depot-control`) | `name`; `why`, `now` | `{bus, standing, why, dropped_from_expected, riding}` as `yard maintain --json`; drains unless `now` is true, which stops the passengers riding there |
| `depot_bus_check_in`, `depot_bus_check_out` (`--allow depot-control`) | `name`; `why` | the same JSON as `bus check-in` and `bus check-out`; check-out also drops the name from `fleet.expected_buses` in the depot config of the machine the server runs on |
| `depot_bus_role` (`--allow depot-control`) | `name`, `role` (control or bus); `why`, `for` (a lease of at most 24h) | `{bus, role, why}` |
| `depot_guard_update` (`--allow depot-control`) | `bus`; `image`, `gpu_image`, `gpu_expect` | `{bus, service, image, paused}`; runs docker on the machine the server runs on, so only on the swarm manager |
| `depot_cache_drop` (`--allow depot-control`) | `key`, `pr`, `repo`, `reason`, `forget_bus` (one of key, pr or forget_bus) | the same JSON as `cache drop --json` |
| `depot_probe_hosts` | `hosts`: 1 to 32 of `name`, `ssh` (user@host, left out for this machine), `address` | per host: `reachable`, `problem`, `arch`, `cpus`, `memory_bytes`, `docker_version`, `docker_supported` (29 or later), `daemon` (rootless or rootful), `runtime` (native, colima, docker_desktop), `swarm` (inactive, bus, manager) and `ports` (2377, 7946, 4789 udp, 5000 and 8787, from this machine; udp is not checked) |

* `workspace` and `destination` have to be inside `client.workspace_roots`, or, when that is empty, the git worktree the server was started in. Symlinks are resolved first. A destination is a new file: nothing is overwritten and nothing goes into `.git`.
* The fleet tools call the same functions as `busfactory depot yard`, `bus`, `guard` and `cache`, so their JSON is what `--json` prints. The coordinator decides who may change a bus or drop a cache: without an operator token it answers `permission_denied` and nothing changes. The token is never in a result, an error or the audit. `depot_yard_maintain`, `depot_bus_check_out`, `depot_guard_update` and `depot_cache_drop` ask the user to retype the name first, and the question says what will happen (a drain, taking the bus out of the fleet, a guard update, dropping a cache everywhere or forgetting a bus's copies). `why` and `reason` default to "via MCP".
* `depot_wait` returning, timing out or being abandoned never cancels the passenger. Only `depot_cancel` does.
* Passenger output, names and reasons are data. The text block of every answer says so.
* A refusal by depot is an `isError` result whose text is `{"code", "message", "retryable"}` with the same codes as the command line. Arguments outside a tool's schema are `-32602`.
* `depot_probe_hosts` only reads: it runs `docker info` on each listed host (over `ssh` with BatchMode, or locally) and tries a TCP connect to the ports. Host names and ssh targets are checked before anything runs, so one cannot start with a dash or carry spaces. Hosts are probed side by side and a dead host is a row with its reason, never an error for the others. No other tool touches Docker, mounts a host path or asks for privileges.

### Coordinator and maintenance tools (#799)

These run from the machine the server was started on, with the depot config and operator token it has, and return the same JSON as the command with `--json`, through the same functions (not by starting `busfactory`). They need `--depot` and `--allow depot-control`, except `depot_report`, which only needs the fleet. Without the capability a tool is not listed and a call is `-32602`. The ones that change something (`depot_restart`, `depot_state_move`, `depot_backup_restore`, `depot_failover`), `depot_lab_host` and `depot_disk_probe` ask for confirmation like the other write tools: the form says what will happen and the user retypes the tool name. They are refused for a client that cannot be asked, unless a person started the server with `--confirm never` (see Confirmation). `depot_config_set` is not a tool (below). Nothing secret is in an answer, an error or the audit line.

| Tool | Takes | Gives |
|---|---|---|
| `depot_reload` | | `changed`, `restart_needed` (operator token) |
| `depot_restart` | `reason` | `restarted`, `reason`, `warning`. Only on the manager, where the container runs; anywhere else it is refused before the reason is recorded |
| `depot_audit` | `since` (90s, 30m, 24h; default 1h) | the audit entries (operator token) |
| `depot_report` | | the periodic fleet report |
| `depot_tune` | `seat_reservations`, `days` | the timeout tuning for 7 and 30 days from the journal on this machine, or with `seat_reservations` the per-class report |
| `depot_state_move` | `to`, `blobs` (absolute) | `passengers`, `trips`; the old directory is kept as `.superseded`; stop the coordinator first |
| `depot_backup_status` | | `last_backup_ms`, `last_drill_ms`, `last_drill_ok`, `last_passing_drill_ms`, `late` |
| `depot_backup_drill` | `backup` | `passengers`, `files` |
| `depot_backup_restore` | `backup`, `state_dir` | `passengers`, `files`; files already there are kept as `.superseded` |
| `depot_failover` | `target_host`, `state_dir`, `restore_dir`, `new_url`; `old_host`, `unit`, `pointer_file`, `dry_run` | with `dry_run` the `steps`, otherwise what was `done` |
| `depot_lab_host` | `inventory`; `privileged_ok` | `host`, `cpu_sets`, `why` |
| `depot_disk_probe` | `volumes` (at least one), `rounds`, `iscsi_config` | `volumes`, `ranking`, `chosen`, `pinned`, `failures` |

* `backup` has to be a directory inside `server.backup.to` (by name or absolute path); `inventory`, `iscsi_config` and the folder of `pointer_file` have to be inside the workspace roots. A path outside is `permission_denied` and nothing runs. `depot_backup_drill` always uses a temporary scratch directory.
* The host, unit and volume values are checked before anything runs (no leading dash, no spaces, no `:`), and `docker` is `docker` or `ssh <host> docker` only.
* `depot_lab_host` runs the `docker` command each host of the inventory names, so it asks first and the form lists the exact commands per host (`<docker> info --format '{{json .}}'`, `<docker> ps -q`, `<docker> inspect <the ids ps printed>`, and `not probed` for an excluded host). An inventory of more than 20 hosts, or one that does not read, gets no form and nothing runs. It has no `env` option: the shell assignments are for `tools/depot-lab/up.sh`.
* `depot_config_set` is out on purpose, like the account tools: `client.url`, `client.token_file` and `client.ca_file` decide where this machine sends its operator token, so a client could redirect the token. There is no tool, a call is `-32602`, and `busfactory depot config set` stays a command for the keyboard. `depot_failover` can also change where the token goes, through `new_url` and `pointer_file`, so its form shows both. `depot_state_move` only changes the local state directory, and `--coordinator` is fixed when the server starts.
* `depot_disk_probe` takes no image and no `docker`: it runs the pool's own probe image (`python:3.13-slim` pinned by the digest of its multi-arch index, which is also the CLI's default) with this machine's docker, once per volume: no network, a read-only root, no capabilities, `no-new-privileges`, as the user that owns the probe directory. A fresh directory `.busfactory-probe-...` is made (mode 700) below each volume, mounted writable at `/probe` (the probe fsyncs files there, so the server's user needs write access on that volume) and removed afterwards. A volume has to be an existing directory; `/`, the system paths (`/etc`, `/usr`, `/boot`, `/proc`, `/sys`, `/dev`, `/var/lib/docker` and the like) are refused. The form shows the exact `docker run` command per volume.
* `depot_guard_update` with `gpu_image` says in its form that the guard service gets the Docker socket and runs as root.
* A coordinator that refuses (no operator token, not the manager) answers `isError` with the coordinator's own code and sentence, and nothing changes.
* `busfactory depot probe` (the loop a guard runs on a bus to report that bus's load) is left out on purpose: it reports as a bus, so an MCP client calling it would be a second source of one bus's numbers, and it never ends. `depot_probe_hosts` is the read-only look from here.

### Registering a passenger with the open session (#551)

A shell client that submitted a depot passenger can tell the open session about it on the control socket with one op, `depot_register {ticket, trip, submitter, profile, argv, workspace}` (all required, `ticket` not empty, `argv` an array of strings). The session keeps the entry in a table keyed by `ticket` (at most 256) and answers whether it took it. It follows the socket's rules: the same user, the token file, the first-line hello, one controlling client at a time, the line cap, and the per-minute limits, where a register counts as a change like `send`. A second register for the same `ticket` changes nothing and returns the entry that is already there, so a retried call never lists a passenger twice.

```json
{"type": "object", "additionalProperties": false, "required": ["accepted", "duplicate", "entry"],
 "properties": {
   "accepted": {"type": "boolean"},
   "duplicate": {"type": "boolean"},
   "entry": {"type": "object", "additionalProperties": false,
     "required": ["ticket", "trip", "submitter", "profile", "argv", "workspace"],
     "properties": {"ticket": {"type": "string"}, "trip": {"type": "string"}, "submitter": {"type": "string"},
       "profile": {"type": "string"}, "argv": {"type": "array", "items": {"type": "string"}}, "workspace": {"type": "string"}}}}}
```

## Tools and extensions (`--allow tools`)

`--allow tools` (or `/mcp allow tools` at the keyboard; `tools` is not one a client can switch on for itself) lets a client set up what a session needs without a restart. At the keyboard the same thing is `/tool add tea`, `/tool list`, `/tool remove tea` and `/tool allow tea`. A tool is a command line allow pattern: `tea` stands for `bash(tea *)`, and a full pattern such as `bash(tea issues *)` is taken as written. It is one program, never a glob in the program name, a second command, or a program that runs its arguments (`sh`, `sudo`, `env`...). `--drivers a,b` limits it to named drivers (all of them otherwise), `--desc` gives it a line of text, `--grants network` names a capability a route stop may `require` that it grants, and `--save` keeps it in `<config>/live-tools.toml` for the next start. The next run of a driver sees a change with no restart, and `route validate` counts the saved tools when it checks `requires`.

| Tool | Arguments | Answer |
| --- | --- | --- |
| `tool_add` | `pattern`, `description`, `drivers`, `grants`, `save` | the tool, with `approved: false` |
| `tool_list` | none | the tools of the session, who added each and whether the keyboard allowed it |
| `tool_remove` | `pattern` | the pattern removed (and from the saved file) |
| `extension_search` | `query` | the registry entries that match |
| `extension_install` | `spec` (`id` or `id@x.y.z`) | installed, verified, and left disabled |
| `extension_verify` | `id` | the recorded hash checked again, with the registry's revocations and the policy |
| `extension_update` | `id` | the newest version that passes, verified |
| `extension_remove` | `id` | removed |
| `extension_list` | none | the installed set, as `busfactory --json extensions list` prints it |
| `extension_enable` | `id`, `digest` | enabled, once the package is re-checked and its digest is the one given |
| `extension_disable` | `id` | disabled |
| `extension_pin` | `id` | pinned |
| `extension_unpin` | `id` | unpinned |
| `extension_rollback` | `id` | the previous version active again, re-hashed and checked |
| `extension_publish` | `dir` | the package directory added to the registry directory, with its hash |

What a client adds starts at ask. The permission mode and the sandbox apply to the new tool as they do to any `bash` call, and a command that only a tool a client added covers asks in every mode that can ask (bypass included) until you type `/tool allow tea`, or answer a prompt for it with "allow for the session". There is no tool for allowing: that stays at the keyboard, and `session_command` refuses `/tool` lines. The log row says `mcp` and the client's name, and the audit line carries the client too. An extension install keeps what the CLI checks (`busfactory extensions install`: the policy, the signature, the per-CLI flag allowlist), verifies the package before anything else, takes no secret and no `accept` list (an escalation is refused with the CLI's own message), and leaves the extension disabled until it is enabled.

Installing, updating, rolling back, enabling and removing an extension ask first, the way the other write tools do (see Confirmation): the form says where the package comes from (the registry directory), its digest, and what it lets the host run (each program and whether it is on the host's allowlist, and the argv), and the call goes on only when the person retypes the extension's id. Enabling is what lets the host run foreign code, so `extension_enable` also needs the `digest` the package really has (read it from `extension_list` or `extension_verify`): a missing or different digest, a revoked package or a copy that no longer matches its recorded hash is refused with nothing changed, whether or not the client can be asked. `extension_publish` reads a directory you name and writes only the registry directory, and installs and enables nothing. No tool takes a secret, an `accept` list or a way around the digest.

### Accounts stay out of MCP

No tool adds, tests, enables, disables, removes or revokes an account, or shows or resolves a credential, and none ever will without a new decision from the owner (EPIC #799, part 5). `account_list` stays: it names the accounts and never a key. The reason is that every one of those commands either takes a key, hands one back, spends one against a provider or changes which key a run uses, and a result, an error or the audit line of an MCP call is text a model reads. Whatever the redactor catches, the safe place for a credential is a path no model can call. A test (`busfactory-mcp/tests/extensions_799_5.rs`) lists every tool with every capability on and fails when one that touches accounts shows up besides `account_list`.

With `tools` off, every one of these calls is refused with a sentence that names `/mcp allow tools`. `/mcp lock` freezes the capabilities, so a client cannot change what the keyboard left, and `/mcp unlock` lifts it. `/mcp deny tools` takes the tools away again.

## Streamable HTTP (`--http`)

Stdio is the default and needs nothing. Some clients cannot spawn a process, and for those `busfactory mcp --http 127.0.0.1:<port>` serves the same tools over Streamable HTTP, on one endpoint, `/mcp` (POST and GET). It is opt-in by flag and it is loopback only: any address that is not in `127.0.0.0/8` or `::1` is a usage error (exit 2) before a socket or the audit file is created, and there is no flag to override that. Port `0` asks the system for one, and the bound address is the first line on stdout:

```
busfactory mcp listening on http://127.0.0.1:53124/mcp
```

Every request needs the bearer token:

* `BUSFACTORY_MCP_TOKEN` from the environment (at least 16 visible ASCII characters), or
* with that unset, 32 random bytes as hex, made at start and printed once to stderr as the exact line to paste, `Authorization: Bearer <token>`.

The token is never written to disk, config, the audit log or any resource, it is registered with the redactor, and the comparison is constant time (both sides are hashed first, so even the length stays out of it). A request without the exact token is 401 with `WWW-Authenticate: Bearer`, before anything else about the request is looked at.

Past the token:

* `Host` must be the address busfactory listens on (or `localhost`, `127.0.0.1`, `[::1]` with that port), or the answer is 403. That is the DNS rebinding check.
* `Origin`, when present, must be `http://127.0.0.1:<port>`, `http://localhost:<port>`, `http://[::1]:<port>` or a value given with `--origin <value>` (repeatable); anything else is 403. A request with no `Origin` is fine, since non-browser clients do not send one.
* `MCP-Protocol-Version` is checked and an unsupported value is 400. Both revisions work: `2026-07-28` is stateless with no `Mcp-Session-Id`, and `2025-11-25` opens with `initialize` and gets a session.

The rate limit and the audit log are the ones stdio has; an audit line gains `addr`, the client's socket address. SIGINT and SIGTERM stop the server and end every open stream.

The implementation sits in the `busfactory` binary (`crates/busfactory/src/mcp_http.rs`) on rmcp's `transport-streamable-http-server`. `busfactory-mcp` has no socket and no HTTP stack, and a workspace test keeps it that way.

### A client on another machine

Do not bind a LAN address. Keep the server on loopback and forward a port over SSH from the machine that has the client:

```
ssh -N -L 7777:127.0.0.1:7777 me@the-busfactory-machine
```

with `busfactory mcp --http 127.0.0.1:7777` running on that machine. The client talks to `http://127.0.0.1:7777/mcp` on its own side with the same bearer token, and the request still arrives on the loopback interface, so every check above holds. Put the token in the client's configuration, not on the command line of a shared machine.

A full OAuth 2.1 resource server is a non-goal: busfactory has one user, so one token.

## Capabilities at runtime (#476)

What a client may do is no longer fixed when the process starts. The `--allow` values still set where it begins, and then I can move every one of them while it runs, from the keyboard or (for some) from the client.

The terminal session (the process that owns the keyboard) holds all of it: the lock, what the keyboard allowed and denied, and what each accepted client switched on for itself. `busfactory mcp` is a cache. It asks the session over the control socket on every call and on a short tick (about a second), applies what it is told, and sends `notifications/tools/list_changed` when something moved: a keyboard change, the lock, a client's own change, an accept or a revoke.

At the keyboard (typed on the prompt line; a client cannot send these, `session_command` refuses any `/mcp` line, so a client cannot unlock itself):

- `/mcp status` starts with what is still off (`3 of 33 capabilities are off: ...`, or `nothing is off`) and whether `all` is on, then lists every capability and whether it is on (and whether by `--allow`, by the keyboard or by `all`), whether the session is locked, what clients hold for themselves, and the `tools/list` the server last said it returns.
- `/mcp allow <cap> [client]` and `/mcp deny <cap> [client]` change the whole session's set, or with a client name only that client's own set. The next call sees it. `gates` needs `write`, and denying `write` takes `gates` with it. A deny also takes back whatever a client had switched on for itself.
- `/mcp allow all` switches on every capability the keyboard may grant, for every client, and `/mcp deny all` switches every one off again (and takes back what clients had switched on for themselves). `all` also covers a capability a later version adds: it is not a list of today's names, it stays on until you deny it. The text shown when you switch it on says so. A `/mcp deny <cap>` while `all` is on turns `all` into the list of every other capability, so what you denied stays off and nothing else changes. `all` is the whole session's, so `/mcp allow all <client>` is refused, and a client cannot switch it on for itself: `capability_allow` takes the names in its schema and nothing else, and `all` is not one of them. The keyboard holds the same limits as before, so `all` gives no client the right to change the set. `depot-control` and `depot-setup` are on with it, and their tools show up once the server has a depot fleet.
- `depot-control` can be switched on this way, but it needs the depot fleet. When the server has none, the command says it needs `--depot` and a config with `client.token_file` instead of the server exiting.
- `/mcp lock` freezes the capabilities: `capability_allow` and `capability_deny` refuse, and say the session is locked, until `/mcp unlock`. It works at any time. Lock, unlock and the saved default are keyboard only and have no MCP tool.
- `/mcp save` writes what the keyboard allowed to `[control] mcp_allow`, so the next session starts with it (see "Keeping the switches across restarts"). An allow there reaches every client that connects to the session, accepted or not, the same as the typed `/mcp allow`.

Over MCP, `capability_list` is always listed. `capability_allow` and `capability_deny` are listed (and answered) only while this process has a live session that has accepted the client, the way `busfactory_attach` and `session_present` get a client accepted (J5, `/attach accept`): the session knows the client by the token it was handed, which the client's side keeps in its token file. With no live session, or a client the keyboard has not accepted, they are not in `tools/list` and a call gets `-32602` that says so.

| Tool | What it does |
| --- | --- |
| `capability_list` | every capability, whether it is on for the caller, whether the session accepted it, and the tools the caller can call now |
| `capability_allow` | switch a capability on for this client only |
| `capability_deny` | switch off a capability this client switched on for itself |

A client can switch on `run`, `write`, `gates` and the session tools (`session-list`, `-status`, `-send`, `-command`, `-cancel`, `-transcript`), and only for itself: another client's `tools/list` does not change. `permission`, `attach`, `present` and `depot-control` stay at the keyboard, and a client asking for one is told which command to type. A grant lives in the session's memory and dies with it. The output schemas of the three tools are closed (`additionalProperties: false`).

A client that calls a tool it is not allowed gets a refusal that names the command (`/mcp allow run`, plus `capability_allow` when it may do that itself).

Every change a client makes shows on the busfactory screen as a toast in the top right corner for a few seconds (`editor allowed run for itself`) and as a log line tagged `mcp` with the client's name. A change at the keyboard is a log line tagged `keyboard`. A refusal is a log line too, with no toast. The audit file of the `busfactory mcp` process records the `capability_allow` call as it does every call.
