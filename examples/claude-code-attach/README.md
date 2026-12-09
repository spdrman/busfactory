# Attach a Claude Code session to busfactory (spike, #322)

Start busfactory with `busfactory --control-attach --control-present`, and add `busfactory mcp --allow attach --allow present` to
Claude Code's MCP servers. Tell the session "attach to busfactory": it calls `busfactory_attach` and shows a code. Type
`/attach accept <code>` in busfactory. Queue a step with `/attach step <text>`; the session takes it with `next_step`
and answers with `step_result`.

To have a finished turn pull the next step, install `stop-hook.sh` as a `Stop` command hook in your own settings
and `touch ~/.local/state/busfactory/attached` (remove the file to switch it off). busfactory installs nothing.

A workflow step can name this session too: `runtime = "attached"` (see `fixtures/workflows/attached/review-attached.toml`
and `docs/MCP.md`). Run it from the busfactory session you attached to (`/workflow run review-attached <input>`); it is
refused when nobody is attached.
