---
name: busfactory-mcp
description: Use when the user wants to see or drive a running busfactory terminal session from Claude Code (list sessions, read status, send a prompt, run a slash command, cancel, read the transcript, show a panel, attach). Explains the accept step and the keyboard commands that switch the controls on.
---

# Driving a running busfactory over MCP

The `busfactory` MCP server of this plugin connects to the busfactory TUI that is already running on this machine.
Its tools show up as `mcp__plugin_busfactory_busfactory__*`.

Reading the list and the status is free: `session_list` and `session_status` work without anyone accepting anything and never take the controller slot. `session_transcript` is a read too, but it takes the slot (see below).

What acts on the session needs the person at the busfactory keyboard:
1. In busfactory, type `/attach control present on` (panels), `/attach control attach on` (attached workflow steps) and,
   only if the person wants it, `/attach control permission on` (answering permission prompts).
2. The first panel or attach request opens a pop-up in busfactory for this client name (`claude-<pid>`). The person
   presses Enter to accept or Esc to refuse. The accept lasts until busfactory exits.
3. Only one client controls the session at a time (`session_send`, `session_command`, cancel, permission, `session_transcript` and panels (`session_present`) take the slot).
   `session_list`, `session_status` and attach never do, so a session that read the transcript holds the slot until it leaves.

Rules: never send a prompt, a command or a cancel the person did not ask for; say what you sent. A refusal names the
command that fixes it ("panels are off", "another client controls this session", "use --client-name"), so quote it.
`session_command` refuses commands that open a screen; those are keyboard only.
