# 06. CLI

`busfactory` is one binary. With no subcommand on a TTY it opens the dashboard. Everything the TUI can do has a subcommand or flag, so scripts and CI get the same engine.

## 1. Surface

```
busfactory [OPTIONS] [PROMPT]                 open the TUI (optionally with a first prompt)
busfactory run [OPTIONS] <PROMPT>             headless session, NDJSON events on stdout
busfactory driver  list | show <name> | new <name> | validate [path] | import <dir> | where
busfactory account add <name> --provider <id> [--key-stdin|--env VAR|--file PATH] [--base-url URL] [--label TEXT]
             list | show <name> | test <name> | remove <name> | enable|disable <name> | revoke <name>   (revoke: OpenRouter keys only)
busfactory session list | show <id> | resume <id> [--run <run-id>] [MESSAGE] | export <id> [--format md|jsonl] | log <id> | replay <id> | prune [--older-than 30d]
busfactory transfer create [--topic T] [--outcome O] | list | show [PATH]
busfactory logbook show | new <topic> | update <section> <text>
busfactory memory recall <query> [-k N] | add <text> [--type T] [--scope S] | index
busfactory route list | show <name> | validate [<name>|<path>|<file>.busfactory] | run <name> <input> [--approve <stop>]...
               resume <run-id> [--approve <stop>]... [--applied <stop>]... [--not-applied <stop>]...
               pack <name>... -o <file>.busfactory [--description T] [--with-drivers] [--force]
               install <file>.busfactory [--user] [--force] [--allow gates]
               plan <target> --dry-run [--locked <plan.json>] | diff <a> <b> | manifest <target> [--input <text>|-] | export <target> [--dir <dir>] [--apply <hash>]
busfactory runs list | inspect <run> [--node ID | --event N] | replay <run> [--offline] [--events] | rerun <run>   recorded runs (15-recorded-runs.md)
busfactory sessions [list] | tap <session> [--follow] | hooks install|uninstall --client claude | allow-transcripts claude [--revoke]   Claude Code sessions open in other terminals, read-only (17-tap-in.md)
busfactory extensions search <query> | install <id>[@ver] | verify|update|disable|enable|pin|unpin|rollback|remove <id> | list | test <path-or-id> --fixtures | publish <dir>   extensions for official CLIs (16-extensions.md)
busfactory timetable print [<name>] [--bin <path>]   the config's [[timetable]] runs as a crontab line, a launchd plist and systemd units; prints, installs nothing (#391, docs/MCP.md)
busfactory config path | show | init | validate | edit
busfactory mcp [--allow write|gates|run|session-*|permission]... [--session <id>] [--allow-tool <pattern>]... [--http <ip:port> [--origin <o>]...]   MCP server (section 8, docs/MCP.md)
busfactory doctor
busfactory completions <bash|zsh|fish|powershell>
busfactory version
```

Global options (before or after the subcommand):

| Flag | Meaning |
|---|---|
| `--model <alias\|id>` | lead model for this session |
| `--instructor <alias\|id\|off>` | instructor model, or disable |
| `--navigator <alias\|id\|off>` | navigator model, or disable |
| `--account <name>` | explicit account for the lead (04 section 4.1 stop 1) |
| `--driver <name>` | run the session as this driver (01 section 4.2) |
| `--drivers <json>` | inline definitions, highest precedence |
| `--permission-mode <mode>` | `default`, `accept-edits`, `dont-ask`, `bypass`, `plan` |
| `--allow <tool>` / `--deny <tool>` | adjust the lead's tool policy for the session (repeatable) |
| `--topic <name>` | logbook/transfer topic |
| `--cwd <dir>` | project directory |
| `--config <path>` | config file override |
| `--json` | machine output where it applies (section 4) |
| `--no-hooks` | do not run any hooks (prints a warning) |
| `--theme <name>`, `--ascii`, `--no-mouse` | UI |
| `-v`, `-vv`, `-q` | log verbosity to the log file (never to the terminal in TUI mode) |
| `--trace <file>` | write a Chrome trace of commits and effects (08 section 6) |
| `--no-control` | the terminal session opens no control socket for `busfactory mcp --session` (section 8) |
| `--control-permission` | a client of `busfactory mcp --allow permission` may answer this session's permission prompts; off, only the keyboard can |
| `--control-attach` | a driver session may attach through `busfactory mcp --allow attach`, accepted by a typed `/attach accept <code>` (#322) |
| `--control-present` | a client of `busfactory mcp --allow present` may put a read-only panel on the screen, the first one accepted at the keyboard (#322) |

The user config's `[control]` table switches the last three on at start (#516, `docs/MCP.md`); a flag wins over `false` there.

## 2. `busfactory run`

The headless mode. Stdout is NDJSON, one event per line, stderr is human-readable status. The prompt comes from the argument or stdin (`-` or no TTY on stdin). An argument is visible to every local user in `ps` while the run lives, and in shell history when typed, so pipe anything secret (`busfactory mcp` always does, for the input of a route run).

```bash
busfactory run --driver code-reviewer --json "review the diff on this branch" > events.jsonl
echo "summarise README.md" | busfactory run --model haiku --permission-mode dont-ask
busfactory run --route fix --outcome PARTIAL_PLUS "login fails silently"
```

Event schema (one JSON object per line, `type` discriminated, same names as `Msg`):

```json
{"type":"ShiftStarted","t":"2026-11-07T23:48:05.012Z","run":"01JC…","driver":"lead","model":"claude-sonnet-4-5","account":"anthropic-work"}
{"type":"Stream","run":"01JC…","text":"I'll start by reading"}
{"type":"ToolCallRequested","run":"01JC…","call":{"id":"toolu_…","name":"read","input":{"path":"README.md"}}}
{"type":"ToolCallFinished","run":"01JC…","call_id":"toolu_…","ok":true,"bytes":1842,"ms":3}
{"type":"NavigatorAnswered","junction":1315,"kind":"which_file","choice":"src/auth.ts","p":0.94,"verdict":"sharp"}
{"type":"InstructorSpoke","checkpoint":"before_plan","advice":"plan skips auth","tokens_read":122000}
{"type":"PermissionNeeded","id":"01JC…","run":"01JC…","tool":"bash","input":{"command":"cargo test"}}
{"type":"ShiftFinished","run":"01JC…","status":"completed","turns":7,"usage":{"input_tokens":41200,"output_tokens":3100,"cost_usd":0.19},"summary":"…"}
{"type":"SessionEnd","session":"01JC…","exit_code":0,"transfer":"thoughts/shared/transfers/general/2026-11-07_23-52_review.yaml","cost_usd":0.19}
```

`cost_usd` of `SessionEnd` is what the whole run cost: the lead, the drivers it started and the live CLIs.

Without `--json`, `run` prints the lead's text to stdout as it streams and the final summary, with tool calls as one-line notices on stderr.

Permissions in headless mode: `--permission-mode` decides. `default` with no TTY means `ask` becomes `deny` with a `PermissionNeeded` event followed by `PermissionDecided{decision:"denied",reason:"no tty"}`; use `accept-edits` or `dont-ask` deliberately, or `--allow bash(cargo *)` to pre-approve. `bypass` requires `BUSFACTORY_I_KNOW=1` in the environment as well, so it cannot be enabled by a flag alone.

Stdin after the prompt is a control channel when `--json` is set: lines like `{"type":"Permission","id":"…","decision":"allow"}` or `{"type":"SendMessage","run":"…","text":"…"}` are accepted. That is how an outer orchestrator (or a test) drives a headless session.

## 3. Exit codes

| Code | Meaning | Source |
|---|---|---|
| 0 | success; for `run`, the lead finished `Completed` | |
| 1 | unexpected error (IO, panic caught at the top) | `BusfactoryError::Io` and unknowns |
| 2 | usage error (clap) or invalid arguments | `Usage` |
| 3 | config or driver definition invalid | `Config` |
| 4 | credential missing or rejected, no account for model | `Auth` |
| 5 | provider failed after retries | `Provider` |
| 6 | a tool was denied or blocked and the run could not proceed | `Denied` |
| 7 | interrupted (SIGINT/SIGTERM, `Ctrl+c` twice) | `Interrupted` |
| 8 | token or cost budget exceeded | `Budget` |
| 9 | the journey of `route run` or `route resume` needs a person | `NeedsPerson` |
| 10 | the lead run ended `Failed`, `Partial` or `Cancelled` | `Run` |
| 11 | `doctor` found problems | |
| 12 | `driver validate`, `route validate`, or `route plan`, `diff`, `manifest` or `export` found errors (the route gets no plan) | |
| 13 | `route plan --locked` found the plan differs from the saved one (drift) | |

`session list --json` and friends exit 0 even when the list is empty.

## 4. `--json` outputs

| Command | Shape |
|---|---|
| `driver list` | `[{name, scope, path, role, model, tools, description}]` |
| `driver show` | the full definition as JSON (frontmatter fields plus `prompt`) |
| `driver validate` | `{ok, errors:[{path, field, message}], warnings:[..]}` |
| `route list` | `[{name, path, description, stops, scope, bundle, source, runnable, not_runnable?}]`, or `{name, path, error, scope, bundle, source, runnable}` for a broken file or a refused bundle |
| `route show` | `{name, path, description, stops:[{driver, prompt, gate?, on_fail?}], source, not_runnable?}` |
| `route validate` | `{ok, errors:[{path, stop, field, message}], warnings:[..]}` |
| `route plan --dry-run` | the compiled plan, `docs/schemas/route/plan-v2.json` (or the validate shape with `ok: false` and exit 12) |
| `route diff` | `{same, a, b, changes:[{path, a, b}]}`, `a` and `b` the two plan hashes |
| `route manifest` | `journey-manifest.json`, `docs/schemas/route/journey-manifest-v2.json` (always JSON) |
| `route export` | `{dir, files, diff, hash}`, or `{written}` with `--apply` |
| `route ps` | `[{journey, route, state, waits:[{stop, reason}]}]`, `waits` being the stops that need an approval |
| `account list` | `[{name, provider, label, auth:"keyring|env|file|none", default_model, status}]` |
| `account test` | `{name, ok, label, org, models:[..], latency_ms}` or `{name, ok:false, error:{kind, message}}` |
| `session list` | `[{id, started_at, ended_at, topic, runs, outcome, cost_usd}]` |
| `runs list` | `[{id, journey_id, provider, state, requires_reconciliation, first_seen, last_seen, events, attempts, drivers, tools, edges:[observed, correlated, inferred, unavailable], gaps, cost:{name, value, unit, quality, source}, corrupt_lines, torn_bytes, unsupported_schema, error}]` |
| `session show` | `{session, runs:[{id, driver, status, turns, usage}], transfer, logbook}` |
| `session log` | NDJSON of the commit log: `{time, intent, changed, at}` |
| `transfer list/show` | the YAML parsed to JSON |
| `memory recall` | `[{path, score, snippet}]` |
| `doctor` | `{checks:[{name, ok, detail}]}` |
| `config show` | the effective merged config (no secrets exist in it) |
| `run` | NDJSON stream (section 2) |

Timestamps are RFC 3339 UTC. Ids are ULIDs as strings. Nothing in any `--json` output contains a credential or a raw transcript body longer than `limits.result_max_bytes`; longer bodies are paths.

## 5. Non-TTY behaviour

- stdout not a TTY and no subcommand: behave as `busfactory run` with the prompt from stdin, and print a one-line stderr note saying so.
- stdin not a TTY and no prompt argument: read the prompt from stdin.
- `NO_COLOR` set or stdout not a TTY: no ANSI in human output.
- `TERM=dumb`: `run` only; the TUI refuses with exit 2 and a message.
- SIGTERM/SIGHUP: graceful shutdown (transfer, snapshot) with a 10 s budget, then exit 7.
- SIGWINCH: resize `Msg`.

## 6. Completions and help

`busfactory completions zsh > ~/.zfunc/_busfactory`. Driver names, account names, session ids and route names complete dynamically (`busfactory driver list --names` is the hidden helper the completion scripts call). `busfactory help <sub>` and `-h` are clap's; `--help` on the root also prints the key map summary.

## 7. Environment variables

| Variable | Effect |
|---|---|
| `BUSFACTORY_CONFIG` | config path |
| `BUSFACTORY_ACCOUNT_<NAME>_KEY` | credential for account `<NAME>` (upper-cased, `-` to `_`), when its auth is `env` |
| `BUSFACTORY_MAX_SPAWN_DEPTH`, `BUSFACTORY_MAX_CONCURRENT_SHIFTS` | limits (01 section 4.4) |
| `BUSFACTORY_OUTCOME` | answers the outcome prompt headlessly |
| `BUSFACTORY_I_KNOW` | required for `--permission-mode bypass` |
| `BUSFACTORY_LOG` | `tracing` filter for the log file, e.g. `busfactory_core=debug` |
| `BUSFACTORY_PROJECT_DIR`, `BUSFACTORY_SESSION_ID`, `BUSFACTORY_SHIFT_ID` | set for hooks and tools, not read by busfactory itself |
| `XDG_CONFIG_HOME`, `XDG_DATA_HOME`, `XDG_STATE_HOME`, `XDG_CACHE_HOME` | 07 section 1 |
| `NO_COLOR`, `COLORTERM`, `TERM`, `EDITOR` | standard meanings |

No environment variable carries a credential except the explicit `env` auth method, and busfactory never enumerates the environment into logs.

## 8. `busfactory mcp`

An MCP server for other programs to read routes through. It starts read-only, speaks stdio unless `--http` is given, and answers `2026-07-28` and `2025-11-25`.

| Flag | Meaning |
|---|---|
| `--allow write\|gates\|run` | add to what the server may do (repeatable); `gates` needs `write`, otherwise exit 2 |
| `--allow session-list\|session-status\|session-send\|session-command\|session-cancel\|session-transcript\|permission` | one live-session tool each, acting on a terminal session that is already open (#274) |
| `--session <id>` | the live session those tools act on; without it the only live one, and a refusal listing them when there are several; needs a session tool, otherwise exit 2 |
| `--allow-tool <pattern>` | pre-approve a tool for runs (repeatable) |
| `--http <ip:port>` | Streamable HTTP on a loopback address instead of stdio; any other address is exit 2 |
| `--origin <origin>` | accept this `Origin` as well as the loopback ones (needs `--http`) |
| `--max-executions`, `--max-concurrent-executions`, `--max-cost-usd` | parse, and exit 2 with "not available yet" |

The tools, resources and prompts are in `docs/MCP.md`. Logging goes to stderr, and each call leaves a redacted line under `<state>/logs/mcp/`.

A terminal session (`busfactory` with no subcommand) opens a control socket for the session tools unless `--no-control` is given: `$XDG_RUNTIME_DIR/busfactory/sessions/<session>.sock`, or `$TMPDIR/busfactory-<uid>/sessions/` without `XDG_RUNTIME_DIR`, with a token file and an info file next to it, all removed on exit. One JSON object per line each way, like the headless control channel in section 2. What a client sends is stepped as if typed and tagged `via: "mcp"` (05 section 2.7, 07 section 2.2). docs/MCP.md, Live sessions, has the checks and the limits.

## 8a. How `route run` runs a file (#427)

`route run`, `run --route`, `/route run` and the `route` tool compile the file to its plan and drive it with the scheduler, journaled under `<state>/route-runs/<run id>/`. Connections, loops, `[limits]`, `[approvals]`, `isolation` on busfactory stops and the `cli.claude`, `cli.codex` and `cli.gemini` runtimes run. A chain with attached stops still runs on the chain runner. The `openrouter` runtime and isolation on a vendor stop have no host yet and start nothing.

A stop that needs a yes (an `[approvals]` capability, data moving to another provider or account, a vendor session that has to start over) stops the run, and the report says what it waits for and the `route resume` command that answers it. Approvals come only from `--approve` on the command line, one per request. A vendor stop needs its extension installed (`busfactory extensions install <id>`) and runs only in a session opened with `route run`, `run --route` or `route resume`. Its trace is under `<state>/traces/<run id>/`. Stops run one at a time, whatever `max_parallel` says. MCP `route_run` still refuses what the chain runner could not run.

## 9. Where routes come from, and `.busfactory` bundles

busfactory reads two directories, in this order: the project's `.busfactory/routes/` (the project is `--cwd`, or the directory the session starts in; busfactory does not walk up from it) and the user's `routes/` in the config directory (`~/.config/busfactory/routes/`). In each it reads the loose `*.toml` files and the `*.busfactory` bundles. A name in the project hides the same name in the user's directory; inside one directory a loose file hides a bundled route of the same name, and an earlier bundle (by file name) a later one. The list is read again every time anything lists or runs, so a file copied in mid-session shows up on the next `/route list` without a restart.

`route list` says where each one came from in its last column (`--json`: `scope`, `bundle`, `source`): `project`, `user`, or `project bundle kit.busfactory`. A route written as a project route is only seen by sessions started in that same project directory; one that every session should see belongs in the user scope (`route install --user`, or `scope: "user"` through MCP).

A bundle is a plain, uncompressed tar with the extension `.busfactory` (always `<name>.busfactory`, never a bare `.busfactory`, which is the project directory's name):

```
manifest.toml            format = 1, name, description, routes = [...], drivers = [...]
routes/<name>.toml    one per route the manifest lists, byte for byte as on disk
drivers/<name>.md         optional: driver definitions the routes name
README or README.md      optional
```

`busfactory route pack` writes one. By hand, list the files by name and keep to ustar: GNU `tar --format=ustar -cf kit.busfactory manifest.toml routes` (GNU's default format works too), or on macOS `COPYFILE_DISABLE=1 tar --format=ustar -cf kit.busfactory manifest.toml routes`, so no `._` or extended-attribute entries go in. A pax archive (`tar --format=posix`, or any tar that adds pax headers) is refused, and so is `tar -cf kit.busfactory .`, whose entries start with `./`.

Loose `.toml` files stay the editable source: `/route save` and the MCP write tools write loose files, `pack` builds a bundle from them, `install` unpacks one. A bundle is read in memory and never unpacked to disk just to be listed. It is refused whole, with nothing of it listed or run, when any of these holds: it is over 1 MiB or has more than 64 entries; an entry is over 64 KiB, a symlink, a hard link, a device, a fifo, a pax or GNU extension header, an absolute path, a path with `..`, a duplicate, or anything outside the layout above; a name does not match `^[a-z0-9][a-z0-9_-]{0,63}$`; a header is cut short, has a bad checksum or a size that is not plain octal; a file is not UTF-8, holds a control character (raw, or through a TOML or YAML escape, so no escape sequence can reach a terminal) or text the redactor would change; the manifest does not list exactly what is there; a route does not parse, has more than 32 stops or a `name` that is not its file name; a driver file does not parse or names another driver. A refused bundle shows in `route list` as one row named after its file, with the reason. At most 64 bundles are read in one directory; past that each further bundle is a row saying it was not read.

Every file is opened without blocking and has to be a regular file of a sane size (a bundle 1 MiB, a loose route 1 MiB), so a fifo, a link to a device or a huge file in a routes directory is a row with the reason, never a hang. What `route list`, `show` and `validate` print, and what the dashboard draws, has escape sequences and control characters taken out, since a loose file can hold them too.

A bundled route with a `gate` is listed but does not run (`route run`, `run --route`, `/route`, the `route` tool and MCP `route_run` all refuse it, and `route validate` warns): a gate is a shell command from someone else that runs as you. You trust it by installing the bundle with `--allow gates`, which writes the route as a loose file of yours.

- `route pack <name>... -o <file>.busfactory` puts the named routes (whichever source wins each name) into a bundle named after the file. `--with-drivers` adds the project or user definition of each driver the stops name (built-ins need none). It never replaces a file without `--force`, and the bundle it writes is read back through every check first. The output is deterministic: the same files give the same bytes.
- `route install <file>.busfactory` writes the routes (and drivers) into the project's `.busfactory/` or, with `--user`, the user's config directory, through the checks of `route_create`: the name rule, 64 KiB, 32 stops, `route validate` against the drivers you have plus the bundle's own, the redactor, and the gate rule. `--allow gates` is also what a driver needs that has hooks, a permission mode, an `account`, a non-empty `fallback`, `memory: user` or an `initial_prompt` (`memory: project` and `local` stay in the project and are not gated); its `tools` are not gated, since every tool call still goes through the permission rules. A driver with a built-in's name (`lead`, `explore`, ...) replaces that built-in for every session, so it needs `--force` and install says which built-in it replaces. Every check runs before anything is written. A file that is already there is only replaced with `--force`. The routes and drivers directories, and the `.busfactory` (or config) directory above them, have to be real directories: a symlink at any of them is refused (the user's config directory itself may be a link, which install resolves first). Install stages every file under a random name made with `O_CREAT|O_EXCL` (which never follows a symlink), mode 0600, then renames them into place, and a failure removes the files and directories it made, but a file replaced with `--force` before a later rename failed cannot be put back. The files are byte for byte as in the bundle, so pack then install gives identical files.
- `route validate <file>.busfactory` checks a bundle; `route validate` with no argument checks every loose file and bundle in both directories.

## 10. Compiling a route (#283)

`busfactory route plan <target> --dry-run` compiles a route (a name, found as `route run` finds it, or a path) against the drivers discovery finds and prints the plan: every stop with its key, driver, runtime, resolved mode, prompt hash and the invocation it would get, the typed connections, fan-out groups, the envelope, the approval boundary and the routing decisions, under one `plan_hash`. Nothing runs, no gate included. `--dry-run` is required: running a plan is the scheduler's (#288), and plan without it is exit 2. A route that does not validate, has a stop that `requires` what its driver's tools don't grant, has more than 256 stops or holds something credential-shaped gets no plan and exit 12. The same input gives the same bytes on any host (`fixtures/routes/plans/` is checked on each one).

`--locked <plan.json>` holds the plan to one saved earlier with `plan --dry-run --json`; any difference (a prompt edited, a driver definition changed, a connection added) is printed as paths like `stops.tests.prompt.sha256` and is exit 13. A saved plan whose `plan_hash` does not match its content was edited by hand, which is said on stderr.

`busfactory route diff <a> <b>` compares two routes or saved plans (`.json`). Stops are matched by key and connections by their ends, so moving a stop in the file is not a change. It always exits 0.

`busfactory route manifest <target> [--input <text>|-]` prints the `journey-manifest.json` a run of the plan starts from (spec section 4.3): the plan hash and every prompt and driver hash, the task input as a hash and a length (`-` reads it from stdin), the busfactory version, OS and architecture, the runtimes, configured models, the routing decisions, the repository's commit and whether it is dirty (git runs with the repository's hooks and filesystem monitor off), and environment variable names, never values. What only a started run can know is `{"unknown": "<why>"}`; what does not apply is `{"not_applicable": "<why>"}`. Writing one per attempt lands with the attempt store (#282).

`busfactory route export <target>` shows the Claude Code driver files (`.claude/agents/<key>.md`, or `--dir`) the route's native drivers would become, as a diff against what is there, and writes nothing. `--apply <hash>` writes them only when `<hash>` is the hash of the diff that preview printed and the files are still what it showed; a symlink or anything not a plain file is refused. A plan needs none of this: the invocation passes native drivers inline with `--drivers`, which writes no file.

The format is in `docs/spec/01-drivers-and-continuity.md` section 8.4 and `crates/busfactory-mcp/schemas/route/v1.json`.

