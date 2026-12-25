# 00. Overview

## What busfactory is

`busfactory` is a terminal app (Rust, ratatui, crossterm) that runs a lead AI driver, lets it assign to sub-drivers, keeps an instructor watching the whole session, and carries state across sessions through logbooks, transfers and memory. It is one binary, one crate name, `busfactory`.

It recreates three things and welds them into one program:

1. **The sub-driver model from Claude Code.** Driver definitions are Markdown files with YAML frontmatter. They live at project or user scope, carry a tool allow-list and a model choice, get assigned to automatically or invoked by name, run in the foreground or the background, can be resumed, and run in an isolated context whose only output back to the parent is a result message. Hooks fire around tool calls and around the driver's lifecycle.

2. **The continuity model from Continuous-Claude-v3.** "Continuous" there means: a logbook tracks state inside a session, a YAML transfer carries it to the next one, a memory store accumulates learnings, hooks save state before compaction and load it at session start, and meta-routes chain drivers (sleuth, then premortem, then kraken, then arbiter...). The mantra is "compound, don't compact". busfactory keeps the shape and drops the Python, Docker and PostgreSQL.

3. **The dashboard UI from the screen recording.** A lead session box, a junction layer that makes cheap routing decisions, three drivers driver cards with progress bars, an instructor rail that wakes on checkpoints ("before a plan", "same error x2", "before done"), a session log and a status bar. Section 04 grounds every widget in the frames.

## Sources I read for this spec

- `https://code.claude.com/docs/en/sub-drivers`, the whole page in three passes (frontmatter table, built-in drivers, delegation, foreground/background, resume, context isolation, junctions, memory scopes, hooks, examples, transcripts, compaction).
- `https://code.claude.com/docs/en/hooks`, the event table, stdin JSON shape, exit code semantics, hook types and timeouts.
- `parcadei/Continuous-Claude-v3`, default branch `main`: README (1288 lines), `.claude/hooks/README.md`, `.claude/hooks/src/pre-compact-continuity.ts`, `session-start-continuity.ts`, `.claude/skills/create_transfer/SKILL.md`, `continuity_logbook/SKILL.md`, `driver-context-isolation/SKILL.md`, `.claude/agents/scout.md`, `maestro.md`, `maestro.json`, `kraken.json`, `.claude/rules/proactive-delegation.md`, `driver-model-selection.md`, `.claude/settings.json`, `skills/skill-rules.json`, `docs/MULTI-SESSION-ARCHITECTURE.md`, and the full tree (1176 paths: 32 drivers, 108 skills, 30 hooks).
- Frames `f01.png` to `f37.png` of the recording (720x900 each, one per second, terminal reported as `98x46`).

What I could not verify is listed in section 11 and in the PR body.

## Vocabulary

I use these words consistently across the spec.

| Word | Meaning |
|---|---|
| **driver definition** | A Markdown file with YAML frontmatter that names a driver, says when to use it, and restricts its tools and model. |
| **role** | One of `lead`, `driver`, `instructor`, `navigator`. The lead talks to the user and assigns. Drivers are the sub-drivers. The instructor reads everything and only speaks at checkpoints. The navigator is the junction layer: a cheap model that answers small routing questions. |
| **run** | One execution of a driver definition with one prompt: its own conversation, its own tool loop, its own result. A sub-driver invocation is a shift whose parent is another shift. |
| **session** | The top-level unit: a lead shift plus every run it spawned, plus the session log, logbook and transfers. One session per `busfactory` launch unless resumed. |
| **checkpoint** | A named moment where the instructor is consulted: `before_plan`, `same_error_x2`, `before_done`, plus user-defined ones. |
| **junction** | A navigator decision. The recording calls these "junctions" and counts them; busfactory keeps the word. A junction is `sharp` (confidence at or above threshold, acted on in code) or `split` (escalated to the lead model). |
| **logbook** | `thoughts/logbooks/CONTINUITY_<topic>.md`, the within-session state file. |
| **transfer** | `thoughts/shared/transfers/<session>/<timestamp>_<slug>.yaml`, the between-session state file. |
| **memory** | Per-driver persistent directory (`user`, `project` or `local` scope) plus a searchable index. |
| **account** | One login to one provider: a name, a provider id, a credential reference, optional base URL and model aliases. Two Anthropic accounts are two accounts. |
| **provider** | An implementation of the `Provider` trait: Anthropic, OpenAI, Kimi (Moonshot), the fake, and whatever comes later. |

## Design stance

- **The engine does not know about the terminal.** `busfactory-core` compiles without ratatui. Every UI is a consumer of `Msg`s committed into the graph and a producer of `Command`s. This is what makes `busfactory run --json` and the TUI the same program.
- **All state is one Causl graph.** One event, one atomic commit. Widgets are pure functions of derived nodes. The commit log is the audit trail, the snapshot is the save file, and a recorded `Msg` stream replays deterministically. Section 03 has the contract, what I verified about the Rust engine, and the two-backend decision.
- **The model decides delegation, the runtime enforces it.** Tool allow-lists are enforced by the executor, not by prompt text. The model never sees a tool it cannot call.
- **Nothing secret touches disk in plaintext under busfactory's control.** Credentials live in the OS keychain. Logs and transcripts go through a redaction layer.
- **Compound, don't compact.** Before a context is compacted, a transfer is written. At session start, the latest transfer is loaded. Learnings are extracted into memory. This is the Continuous-Claude loop, implemented natively instead of with hooks and a daemon.
- **Everything is bounded.** Channels, result sizes, transcript windows, log files, token budgets. A session that runs for twelve hours must not grow without limit.

## Reading order

00 overview, 01 drivers and continuity (the behaviour), 02 architecture (the shape of the code), 03 state (the Causl graph), 04 providers and accounts, 05 UI, 06 CLI, 07 persistence and config, 08 performance, 09 security, 10 testing, 11 delivery plan, 12 open questions. `docs/DECISIONS.md` records why the contested choices went the way they did.
