#!/bin/sh
# Starts `busfactory mcp` for this Claude Code session. The client name is unique per Claude process (its pid), so
# two Claude sessions never collide on the name, and busfactory's accept (a pop-up, once per name) is per session.
# The binary is the busfactory on PATH. Override it with BUSFACTORY_BIN and the capabilities with BUSFACTORY_MCP_CAPS (comma separated).
BIN="${BUSFACTORY_BIN:-busfactory}"
CAPS="${BUSFACTORY_MCP_CAPS:-session-list,session-status,session-send,session-command,session-cancel,session-transcript,permission,attach,present,attach-run}"
# No globbing when BUSFACTORY_MCP_CAPS is split below.
set -f
set --
OLDIFS=$IFS; IFS=,
for c in $CAPS; do set -- "$@" --allow "$c"; done
IFS=$OLDIFS
exec "$BIN" mcp --client-name "claude-$PPID" "$@"
