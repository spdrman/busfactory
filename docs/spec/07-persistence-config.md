# 07. Persistence and config

## 1. Locations

XDG on every platform. On macOS busfactory still uses the XDG layout under `$HOME` (`~/.config/busfactory`, not `~/Library/Application Support`), because the files are meant to be found, edited and version-controlled by hand. The `directories` crate is not used for that reason; `etcetera` with the XDG strategy is.

| Purpose | Path (default) | Env override |
|---|---|---|
| config, user agents, user routes | `~/.config/busfactory/` | `XDG_CONFIG_HOME` |
| memory, learnings, index | `~/.local/share/busfactory/` | `XDG_DATA_HOME` |
| sessions, snapshots, transcripts, logs | `~/.local/state/busfactory/` | `XDG_STATE_HOME` |
| caches (model tables, tokenizer, worktrees) | `~/.cache/busfactory/` | `XDG_CACHE_HOME` |
| project scope | `<project>/.busfactory/` | |
| continuity files | `<project>/thoughts/` | `continuity.dir` in config |
| a live session's control socket, token and info (#274) | `$XDG_RUNTIME_DIR/busfactory/sessions/`, else `$TMPDIR/busfactory-<uid>/sessions/` | `XDG_RUNTIME_DIR` |

Full tree:

```
~/.config/busfactory/
├── config.toml
├── drivers/*.md
├── routes/*.toml
└── keys.toml                  # key map overrides only

~/.local/share/busfactory/
├── driver-memory/<driver>/MEMORY.md, *.md
├── driver-memory/lead/LEARNINGS.md
└── index.sqlite               # sessions, runs, memory FTS5 (section 2.3)

~/.local/state/busfactory/
├── sessions/<session-ulid>/
│   ├── session.json           # id, started, topic, cwd, lead driver, outcome
│   ├── graph.snapshot.json.zst
│   ├── commits.jsonl.zst      # rotated per 50k commits: commits.0001.jsonl.zst
│   ├── msgs.jsonl.zst         # redacted Msg recording for replay
│   └── runs/<run-ulid>/
│       ├── meta.json
│       ├── transcript.jsonl   # append-only, redacted (section 2.2)
│       ├── result.md          # when the summary was capped
│       └── artifacts/         # copies of files reported via report_artifact (opt-in)
└── logs/
    ├── busfactory.log              # tracing, daily rotation, 7 files kept
    └── hooks/<session>/<event>-<ts>.log

~/.cache/busfactory/
├── models/<provider>.json
└── worktrees/<session>/<run>/  # isolation: worktree checkouts

<project>/.busfactory/
├── drivers/*.md
├── routes/*.toml
├── triggers.toml
├── rules/*.md
├── driver-memory/<driver>/
├── driver-memory-local/<driver>/   # gitignored
└── settings.toml                 # project overrides of config.toml (hooks, limits, defaults)

<project>/thoughts/
├── logbooks/CONTINUITY_<topic>.md
└── shared/transfers/<topic>/<ts>_<slug>.yaml
```

`busfactory init` creates `.busfactory/` with a sample driver, `settings.toml`, and adds `.busfactory/driver-memory-local/` to `.gitignore`.

## 2. Formats

### 2.1 Snapshot and commit log

`graph.snapshot.json.zst`: the `busfactory-graph` `Snapshot` (03 section 4) as JSON, zstd level 3. Written when `model:persist:due` is true (every 64 commits or 30 s, whichever first) and on shutdown. Written atomically: temp file in the same directory, fsync, rename.

`commits.jsonl.zst`: one `Commit` per line, appended through a zstd frame writer that flushes every 100 lines or 2 s. A session's full history is the last snapshot plus the commits after its `time`.

`session.json` carries `schema_version`; a snapshot from an older version is migrated at hydrate (03 section 9).

### 2.2 Transcripts

`runs/<id>/transcript.jsonl`, one JSON object per line, append-only, redacted on write:

```json
{"t":"2026-11-07T23:48:05.012Z","type":"message","role":"user","blocks":[{"type":"text","text":"…"}]}
{"t":"…","type":"message","role":"assistant","blocks":[{"type":"tool_use","id":"toolu_…","name":"read","input":{"path":"README.md"}}]}
{"t":"…","type":"tool_result","id":"toolu_…","is_error":false,"bytes":1842,"content":"…"}
{"t":"…","type":"usage","input_tokens":1200,"output_tokens":80,"cache_read":900}
{"t":"…","type":"compact_boundary","trigger":"auto","pre_tokens":167189}
{"t":"…","type":"hook","event":"pre_tool_use","command":"./scripts/guard.sh","exit":0,"ms":12}
{"t":"…","type":"end","status":"completed","turns":7}
```

A user message that a client of `busfactory mcp` sent into a live session (#274) carries `"via":"mcp","client":"<name>"`; one typed at the keyboard carries neither. A message to the running lead gets a user line too, tagged the same way.

Tool result content over `limits.transcript_result_max_bytes` (64 KiB) is stored as the first 64 KiB plus `"truncated": true, "full": "runs/<id>/results/<call>.txt"`.

`busfactory session export <id> --format md` renders the transcripts into one Markdown file per run.

### 2.3 Index

`index.sqlite` (rusqlite, bundled SQLite, WAL mode):

```sql
CREATE TABLE sessions (id TEXT PRIMARY KEY, started_at TEXT, ended_at TEXT, cwd TEXT, topic TEXT,
                       lead_driver TEXT, outcome TEXT, cost_usd REAL, runs INTEGER);
CREATE TABLE runs     (id TEXT PRIMARY KEY, session_id TEXT, parent_id TEXT, driver TEXT, role TEXT,
                       model TEXT, account TEXT, status TEXT, started_at TEXT, ended_at TEXT,
                       turns INTEGER, input_tokens INTEGER, output_tokens INTEGER, cost_usd REAL, summary_head TEXT);
CREATE VIRTUAL TABLE memory_fts USING fts5(path, scope, kind, content, tokenize = 'porter unicode61');
CREATE TABLE memory_files (path TEXT PRIMARY KEY, scope TEXT, kind TEXT, mtime INTEGER, hash TEXT);
```

`memory_fts` indexes `driver-memory/**/*.md`, `LEARNINGS.md`, `thoughts/logbooks/*.md`, `thoughts/shared/transfers/**/*.yaml` for the current project and user scopes. `busfactory memory index` rebuilds; the `session_start` and `session_end` stops re-index changed files by mtime and hash. `recall` is `bm25` ranked with a snippet.

The index is a cache. Deleting it loses nothing; `busfactory memory index` and `busfactory session list --rebuild` recreate it from the files.

### 2.4 Driver definitions, routes, transfers, logbooks

Markdown with YAML frontmatter (01 section 1), TOML (01 section 8.4), YAML (01 section 8.2), Markdown (01 section 8.1). All plain text, all meant to be committed.

## 3. Config file

TOML. User config at `~/.config/busfactory/config.toml`, project overrides at `.busfactory/settings.toml`, merged with project winning per key (tables merge, arrays replace, except `[[account]]`, `[[provider]]`, `[[timetable]]`, `[control]`, `tools.depot_local` and `limits.max_project_entries`, which are user-only, and `[hooks]` and `tools.depot_switchboard`, which concatenate). `busfactory config show` prints the merged result; `busfactory config validate` exits 3 with the path and line of the first error.

```toml
[defaults]
account = "anthropic-work"
model = "sonnet"
instructor_model = "opus"
navigator_model = "fast"
swarm_model = "haiku"
permission_mode = "default"
effort = "high"

[models]
sonnet = "claude-sonnet-4-5"
opus = "anthropic-work/claude-opus-4-1"
haiku = "claude-haiku-4-5"
fast = "kimi/kimi-k2-turbo"

[control]              # user file only (#516); written by /attach control save and /mcp save
present = false
attach = false
permission = false
mcp_allow = []         # or ["all"]: every capability, and any a later version adds

[[account]]            # see 04 section 6
name = "anthropic-work"
provider = "anthropic"
auth = { keyring = true }

[drivers]
extra_dirs = [".claude/agents"]
trusted_dirs = []
reload_on_change = true
roster_stats = false   # true adds "(last 18 runs: 15 completed)" to each roster line, from the index

[skills]               # read after .busfactory/skills and ~/.config/busfactory/skills
extra_dirs = []

[limits]
max_turns = 50
max_tokens_total = 2_000_000
max_cost_usd = 20.0
max_spawn_depth = 3
max_concurrent_shifts = 8
max_live_journeys = 4
max_clis_per_account = 4
max_project_entries = 500_000   # user file only; looked through for what a live CLI loads from the project
max_shifts_per_session = 500
result_max_bytes = 32768
transcript_result_max_bytes = 65536
auto_compact_pct = 80

[navigator]
enabled = true
threshold = 0.85
max_per_turn = 10
label = "NAVIGATOR"

[instructor]
enabled = true
checkpoints = ["before_plan", "same_error_x2", "before_done"]
packet_max_tokens = 400_000

[continuity]
dir = "thoughts"
auto_transfer_on_compact = true
transfer_on_end = true
extract_learnings = true
ask_outcome = true

[memory]
scopes = ["user", "project"]
recall_k = 5

[tools]
web = false
bash_timeout_secs = 120
bash_max_output_bytes = 262144
read_max_lines = 2000

[hooks]
session_start = [{ command = ".busfactory/hooks/load-context.sh", timeout = 10 }]
pre_tool_use = [{ matcher = "bash", command = ".busfactory/hooks/guard.sh" }]

[[timetable]]            # a run an outside scheduler starts; `busfactory timetable print` renders it (#391)
name = "morning-triage"
driver = "explore"
prompt = "summarise what changed overnight"
cron = "30 7 * * 1-5"   # minute hour day-of-month month day-of-week; numbers, *, a-b, a,b, */n
project = "/home/me/proj"
max_cost_usd = 2.5      # optional, becomes BUSFACTORY_MAX_COST_USD: the limit of the whole run, live CLIs included

[persist]
snapshot_every_commits = 64
snapshot_every_secs = 30
commit_history_cap = 4096
session_retention_days = 30
log_files_kept = 7

[ui]
theme = "recording"
ascii = false
mouse = true
hints = true
log_rows = 4
tick_hz = 30

[keys]                  # overrides; names are the actions in 05 section 4
"stop_shift" = "x"
"open_palette" = ":"
```

Unknown keys are warnings with the line number. Every field has a default; an empty file is valid. Secrets are structurally impossible: the `auth` table has no `key` field, and a `key = "..."` entry is a validation error with the message `credentials do not go in config; run: busfactory account add <name> --key-stdin`.

## 4. Retention and rotation

| Thing | Policy |
|---|---|
| `busfactory.log` | `tracing-appender` daily rotation, `log_files_kept` (7) files, each capped at 64 MiB by a size guard that rotates early |
| hook logs | deleted with their session |
| sessions | `busfactory session prune` removes sessions older than `session_retention_days` (30) unless `session.json` has `"pinned": true`; also runs at startup if the last prune was over a day ago |
| commit logs | rotated per 50k commits inside the session dir; pruned with the session |
| worktrees | removed at run end if clean; otherwise kept and listed by `busfactory doctor` |
| model cache | refreshed on `account test` and when older than 7 days |
| memory | never pruned automatically |

## 5. Concurrency between busfactory processes

Two `busfactory` processes in the same project at once is normal (two terminals). Each has its own session directory. Shared files use advisory locks: `index.sqlite` via SQLite's own locking (busy timeout 5 s), logbooks and transfers via `fs4` file locks held for the duration of one write. Both see the latest transfer the way Continuous-Claude's status line does: the newest file by name wins, and both status bars update on the next `session_start`-style reload, which a file watcher on `thoughts/shared/transfers/` triggers.
