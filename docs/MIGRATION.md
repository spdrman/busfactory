# Migration

## To 0.4.1

0.4.1 renamed things, and it does not read what the old names wrote. There are no aliases and no hidden old commands: a name that changed is an error, a warning or silence, depending on where it stands, and the silent ones are listed on purpose below. Nothing is converted for you and nothing is deleted: the files of the older release stay where they are, and the new release refuses to continue them with one sentence that names the file. That is also your way back, so keep them until the new one has run for a while.

The old side of every rename is described by what it was, next to its new name. If you hold an old file in your hand, look for the thing the description says, not for a word.

### Before anything

1. Finish or give up the work in flight on the old release: running sessions, journeys of a route, queued passengers of a fleet. A saved session, a journey journal, a saved plan, a bundle or a trace written by 0.4.0 can't be continued by 0.4.1.
2. Stop the old fleet's coordinator while you convert its config and journal (see A depot fleet).
3. Copy `~/.busfactory`, the project's `.busfactory` folder and `~/.config/busfactory` somewhere safe.
4. Install 0.4.1 and run `busfactory doctor`. It prints what it can't read.

### config.toml

Open `~/.config/busfactory/config.toml` and the project's `.busfactory/config.toml`. Start 0.4.1 once: an old table or key gets one "unknown key" warning and does nothing, so each warning is a line left to move. The unknown keys in `[tools]`, `[control]` and `[depot]` are errors that name the key and the line. The error lists every unknown key of the file at once, and each one says "did you mean" with the closest key of the same table when one is close; a value is never printed. `busfactory doctor` also has a `config folders` row that names the folders in `~/.config/busfactory` that nothing reads, so a folder that kept its old name shows up there.

| What it was | Now |
|---|---|
| the table that held the AI identities (the defaults for them) | `[drivers]` |
| the table of the second-opinion seat that speaks at checkpoints | `[instructor]` |
| the table of the cheap seat that answers small routing questions | `[navigator]` |
| the `[defaults]` keys that named the models of those two seats | `instructor_model`, `navigator_model` |
| the tables that listed recurring starts for an outside timer | `[[timetable]]` |
| the `[limits]` keys that capped concurrent runs and runs per session | `max_concurrent_shifts`, `max_shifts_per_session` |
| the `[[tools.…]]` rules that sent a shell command to the fleet | `[[tools.depot_switchboard]]` |

The dangerous half: the limits and the seat settings of the old tables are gone until you move them, because nothing reads them. Check each warning.

### Routes and drivers

* Files: a route file lives in `routes/` (project `.busfactory/routes`, user `~/.config/busfactory/routes`) and a driver definition in `drivers/`. The folders that held the old names are never read and never moved: copy the files over and rename the contents as below.
* In a route file the entries that held one unit of work are `[[stop]]` tables, the key that named who does it is `driver = "…"`, and the tables that said where to go next are `[[connection]]`. In a saved plan the same keys are `stops`, `driver` and the new plan kind `busfactory.route.plan`. A plan from 0.4.0 is refused with "was written by an older release": compile it again with `busfactory route plan`.
* In a driver file the frontmatter keys keep their meaning, and the memory folder is `driver-memory/<driver>` (it was a folder named after the old word with "-memory").
* A run of a driver is a shift and a go along a route is a journey. A route's `worst_case_driver_shifts` and `max_driver_shifts` replace the two keys that counted runs of the old identities.

### Environment variables

| What it was | Now |
|---|---|
| the variable that capped concurrent runs | `BUSFACTORY_MAX_CONCURRENT_SHIFTS` (the old one is ignored without a word) |
| the variable a hook got with the id of the run | `BUSFACTORY_SHIFT_ID` |
| every variable of the fleet side, with the old prefix | `DEPOT_*` (`DEPOT_CONFIG`, `DEPOT_COORDINATOR_URL`, and `DEPOT_TRIP_ID` for the id of one try) |

`busfactory mcp` takes `--max-executions` and `--max-concurrent-executions` instead of the two flags that counted runs.

### Folders

Nothing is moved. Create the new folder, copy what you want to keep, leave the old one alone.

| What it was | Now |
|---|---|
| the state folder that held saved journeys of a route | `route-runs` |
| the user data folder of driver memory | `driver-memory` |
| the folders of session notes and of the carry-over between sessions | `logbooks` and `transfers` |
| `~/.config` of the fleet client | `~/.config/depot` |
| the hidden folder in a work volume of the fleet | `.depot/` |
| `index.sqlite` | the same name, with a version: a file from 0.4.0 is dropped and filled again by the next `busfactory session list` (a damaged one is set aside as `index.sqlite.damaged`), because it is only a cache |

A saved session, journal or trace from 0.4.0 is not read by 0.4.1 and is not changed by it.

### Hooks

* A hook that read the id of the run from its input gets `shift_id` there now, and `BUSFACTORY_SHIFT_ID` in its environment.
* A matcher of a tool event names tools by the new names, in lower case (`bash`, `edit`, `write`, `assign_driver`, `route_run`). A matcher with an old name matches nothing, so the guard it was meant to be never runs. Start warns once for each matcher that names no tool it knows, and says the lower-case name when only the case is wrong. Names and patterns of Claude Code's own tools are not warned about.
* The warning only reads `[hooks]` in the config files. Hooks inside a driver definition get no warning, so read those by hand.

### MCP clients

A permission rule or a saved call in another program names our tools and arguments, and none of it is warned about there: it just matches nothing.

1. In the client's allow and deny rules, rename every `mcp__busfactory__<tool>`. The tools that changed are the ones about the AI identities and about routes: the `driver_*` tools, the `route_*` tools (create, update, run, validate, list, show, pack, install and the rest), `journey_resume`, `next_stop`, `stop_result`, `stop_ack`, `stop_tool_call`, `logbook_update`, `assign_driver`, `resume_shift`, `timetable_print`, `recorded_runs_list`, `recorded_runs_inspect`, and the status, cancel and explain tools, which are `execution_status`, `execution_cancel` and `explain_execution`. `docs/MCP.md` lists all of them with their arguments.
2. In a saved call, the argument that held the id of a run is `execution` for `execution_status`, `execution_cancel`, `route_run`, `driver_run` and `explain_execution`, `shift` for `session_cancel` and `session_transcript`, and `journey` (or `journey_id` for `journey_resume`) for `route_show_in_session` and the `attached_journey_*` tools. The same key is in the replies. A handle that began with `run-` begins with `execution-` now.
3. The resources are `busfactory://executions/{execution}` and `…/log`; `busfactory://runs/…` is only for recorded runs.
4. A client that did not declare elicitation is still never asked, and the flags stay its only gate. A client that did, and calls a tool that asks with no target it can name (an empty id, an id of nothing), is refused and nothing is started.

### Scripts

* `busfactory run --json` events and the SendMessage control line write `shift` where they wrote the id of the run, and `docs/schemas/cli/run-event.json` says so.
* Commands: `busfactory driver`, `busfactory logbook`, `busfactory transfer`, `busfactory timetable print`, `--driver`, `--drivers`, `--instructor`, `--navigator`, and `busfactory depot <action>` (the old first argument with two dashes is gone).
* A crontab, launchd or systemd entry that the old printer made carries the old flag for the driver and now exits 2. Print them again with `busfactory timetable print` and install the new ones.
* `busfactory` followed by a word that is no command and then a command, such as `busfactory <old-word> run fix`, is refused with a hint (the whole prompt goes in quotes). It used to start a session whose prompt was the first word.

### A depot fleet

Do this with the fleet stopped. The coordinator refuses a journal from an earlier release ("this journal was written by an older release and has to be converted first") and leaves it untouched. This repository has no converter for the journal, so either convert it with a tool you trust and check the result, or start with an empty state folder and keep the old one as the way back (the history stays in the old folder).

1. Config: the table of the fleet's machines is `[buses.<name>]` with the role `bus` (the old role word for a plain machine is gone), the table of the fleet's own settings is `[fleet]`, and `fleet.bus_engines`, `max_bytes_per_bus`, `idle_bus`, `bus_rejoined` replace the keys that named a machine by the old word. A fleet name has at most 19 characters.
2. Words on the wire and in JSON: `ticket_id` (the handle of a unit of work), `trip_id` (one try at it), `/v1/passengers`, `/v1/buses`, `/v1/luggage`, `luggage` and `parcels` folders, `--parcel`, `--require-parcel`, `seat_reservation`, and the HTTP header `depot-protocol: 3` (an older client, guard or runner is refused loudly).
3. Docker: every image, service, volume, secret, config, container and label is named after the depot now (`depot.*`, `depot-*`, `/run/secrets/depot-*`). Remove the old fleet's services before you start the new coordinator: it refuses to start while the Swarm holds services of another build that mount a runner secret.
4. Start in this order: the coordinator, then the guard and runner images, then every client. A client of this build sends portable passengers by default, so upgrade the coordinator before the clients; a new client against an older coordinator falls back to the old single-arch request and says so, and only `--platform any`, `platform = "any"` and `--class` stop with an error there (docs/depot/DEPLOY.md). A profile whose output is a binary for one arch needs `platform = "amd64"` (or `"arm64"`) before the clients are upgraded.
5. `busfactory doctor --depot` and a small passenger on one bus tell you the new fleet works before you move the rest.

### Build caches

The saved build caches start cold. The cache volumes are named after the depot now, so the first build for each cache key compiles everything again. The old volumes stay on the buses until you remove them yourself, and nothing removes them for you.

## From 0.1.0 to 0.2.0

This part is about 0.2.0 only. In 0.2.0 a 0.1.0 config still loaded, and I kept `fixtures/config/` (one file per provider id from 0.1.0) in the test run for exactly that. It is not true of 0.4.1: a config from 0.2.x or 0.4.0 has old table names in it, and the section above this one is what to do about them. What follows is for when you want the new provider forms, and for the three places where 0.2.0 reads a 0.1.0 file differently from how it used to.

The short version of what changed: a provider is now a definition (a preset, or a `[[provider]]` table you write) that names a wire protocol, so a vendor that speaks OpenAI's or Anthropic's or Gemini's protocol is a few lines of config and no code. The full picture is in `docs/PROVIDERS.md`.

## The three cases that change shape

### `openai-compatible` with a `base_url`

In 0.1.0 a local or third-party server was an account on the `openai-compatible` provider with the URL on the account:

```toml
[[account]]
name = "home"
provider = "openai-compatible"
base_url = "http://10.0.0.5:11434/v1"
auth = { none = true }
```

That still works. What 0.2.0 prefers is a `[[provider]]` of its own, because the URL then belongs to a provider id and two accounts can share it:

```toml
[[provider]]
id = "home"
api = "openai-chat"
base_url = "http://10.0.0.5:11434/v1"

[[account]]
name = "home"
provider = "home"
auth = { none = true }
```

`busfactory doctor` prints the exact `[[provider]]` for any `openai-compatible` account that has a `base_url`. A few servers have a preset now (`ollama`, `lm-studio`, `vllm`, `llama-cpp`, `litellm`, `groq`, `openrouter` and others, listed in `docs/CAPABILITIES.md`), and for those you only write the account. Two accounts of one provider id that set different `base_url`s in the old form are still an error, since one provider instance cannot serve both; the fix is two `[[provider]]` ids.

### `api = "responses"`

In 0.1.0 the OpenAI Responses API was a field on the account:

```toml
[[account]]
name = "openai-work"
provider = "openai"
api = "responses"
```

In 0.2.0 that is the same as a provider whose `api` is `openai-responses`, and the account line still works. If you want it written the new way, add `[[provider]] id = "openai"` with `api = "openai-responses"` (a `[[provider]]` with the id of a preset overrides that preset field by field).

### `models.json` files that gain capability fields

Your `~/.config/busfactory/providers/<provider>/models.json` from 0.1.0 has sizes, a family, a deprecated flag and maybe prices. It still loads, and it keeps overriding the built-in table. What is new is that a model entry can also say what the model can do:

```json
{ "id": "my-model", "context_window": 32768, "max_output": 4096, "family": "mine", "deprecated": false,
  "reasoning": true, "capabilities": { "tools": true, "images": false, "logprobs": false } }
```

Every capability field is optional and the layers merge field by field, so an old file that only fixes a context window keeps the built-in table's claims about tools and images instead of wiping them. The older `"effort": true` on an entry still means `capabilities.effort`. If you wrote a file to switch a feature off for a model, the new place to say it is `capabilities`.

## Things that are only new

* `[[account]] fallback = ["other-account"]` and `[defaults] fallback_on = [...]` move a run to the next account when one runs out of quota or is overloaded before the first token. Off unless you write it.
* More `auth` forms: `oauth = true` (where a vendor publishes a login for third-party apps), `sigv4`, `aws_env` and `aws_profile` (Bedrock), `gcloud` (Vertex). The old forms are untouched.
* More providers: `gemini` (the native API), `bedrock` and `vertex` (Claude on those clouds), and the presets in `docs/CAPABILITIES.md`.
* The built-in model tables moved to `catalog/` inside the provider crate (`crates/busfactory-provider/catalog/`). Nothing about `models()` or prices changes, and I fetch no third-party catalog at run time.
* `busfactory doctor` prints a row per provider and warns about a `[[provider]]` no account uses. A `base_url` that is plain `http://` to an address that is not this machine or a private network gets a warning when the config loads.

## From 0.2.x to the EPIC A model (assumption, #295)

I am assuming "migration guidance from v2" in #295 means someone on busfactory 0.2.x (0.2.0 or 0.2.1) moving to what EPIC A added. The issue does not say, and if it meant the v2.0 EPIC A spec instead, this is the wrong document and a spec-delta note is still owed.

This part is about what EPIC A added on top of 0.2.x, and it was true of that release: In Phase 2 and 3 no config key, command or file format of 0.2.x was removed or renamed, as far as I know. The 0.4.1 renames came later and change all of that, so do the section called To 0.4.1 first. What was new in EPIC A, and off until you use it:

* **Routes** keep the v1 file format. The compiler adds a plan with a stable hash (`busfactory route plan --dry-run`) and runtimes beyond `busfactory` (`cli.codex`, `cli.gemini`, `openrouter`) that plan but do not run yet, because the scheduler has no host (D-283, D-359, docs/DEFERRED.md). A route you already have runs on the chain runner as before.
* **Extensions**: `busfactory extensions ...` manages local, signed or unsigned packages from a registry directory you point at. Nothing is installed by default, and nothing is fetched over a network. The program an extension may start has to be on the host's list (`claude`, `codex`, `gemini`, `kimi` and names you add to `extension-policy.toml`). See docs/spec/16-extensions.md.
* **Runs and traces**: `busfactory runs compare`, `runs repro` and `runs inspect --node --json` read recorded traces. They never start a run.
* **OTLP export** has no config key. It does not run, and the `OTEL_*` variables are ignored on purpose (docs/OTEL.md).
* **Driver handoffs between providers** need a recorded consent per transfer once the scheduler runs them (D-360). Today nothing asks, and nothing sends.

If something that is not in the 0.4.1 section above stops working after you move, please tell me.
