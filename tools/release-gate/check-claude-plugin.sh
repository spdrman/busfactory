#!/bin/sh
# Checks the Claude Code plugin under integrations/claude-code/busfactory before a release (#491).
# It fails when a manifest is not valid JSON or lacks name/version/mcpServers, when the wrapper is missing
# or not executable, when a capability the wrapper grants by default is not one `busfactory mcp --allow`
# accepts, and when the marketplace points at a plugin folder that does not exist. Runs from anywhere in the
# checkout, needs only POSIX sh and jq (no cargo). The capability sub-check reads the accepted values from
# `busfactory mcp --help` of BUSFACTORY_BIN or the busfactory on PATH, and is skipped with a message when
# there is none, except when CI is set (then a missing binary fails). Run by the lint job of release-verify.yml after the build.
#
#   tools/release-gate/check-claude-plugin.sh
set -u
cd "$(dirname "$0")/../.." || exit 2

command -v jq >/dev/null 2>&1 || { echo "check-claude-plugin: jq is needed and was not found" >&2; exit 2; }

bad=0
fail() { echo "FAIL: $*"; bad=1; }

# json_ok FILE: the file parses. json_has FILE FILTER: it parses and the jq filter is true.
json_ok() { jq -e . "$1" >/dev/null 2>&1; }
json_has() { jq -e "$2" "$1" >/dev/null 2>&1; }

market=.claude-plugin/marketplace.json
plugin=integrations/claude-code/busfactory
manifest=$plugin/.claude-plugin/plugin.json
mcp=$plugin/.mcp.json
wrapper=$plugin/bin/bf-mcp.sh

# the marketplace
if [ ! -f "$market" ]; then
  fail "$market is missing"
elif ! json_ok "$market"; then
  fail "$market is not valid JSON"
else
  json_has "$market" '(.name | type == "string" and length > 0)' || fail "$market has no name"
  json_has "$market" '(.plugins | type == "array" and length > 0)' || fail "$market lists no plugins"
  for src in $(jq -r '.plugins[]?.source | strings' "$market" 2>/dev/null); do
    [ -d "$src" ] || fail "$market: plugin source $src does not exist"
  done
fi

# the plugin manifest and the MCP config
if [ ! -f "$manifest" ]; then
  fail "$manifest is missing"
elif ! json_ok "$manifest"; then
  fail "$manifest is not valid JSON"
else
  json_has "$manifest" '(.name | type == "string" and length > 0)' || fail "$manifest has no name"
  json_has "$manifest" '(.version | type == "string" and length > 0)' || fail "$manifest has no version"
fi
if [ ! -f "$mcp" ]; then
  fail "$mcp is missing"
elif ! json_ok "$mcp"; then
  fail "$mcp is not valid JSON"
else
  json_has "$mcp" '(.mcpServers | type == "object" and length > 0)' || fail "$mcp has no mcpServers"
fi

# the wrapper, and the capabilities it grants by default
if [ ! -f "$wrapper" ]; then
  fail "$wrapper is missing"
elif [ ! -x "$wrapper" ]; then
  fail "$wrapper is not executable"
else
  # shellcheck disable=SC2016  # the ${...} is literal text to match in the wrapper
  caps=$(sed -n 's/^CAPS="\${BUSFACTORY_MCP_CAPS:-\(.*\)}"$/\1/p' "$wrapper")
  bin=${BUSFACTORY_BIN:-}
  [ -n "$bin" ] || bin=$(command -v busfactory 2>/dev/null || true)
  if [ -z "$caps" ]; then
    fail "$wrapper: no default CAPS line found"
  elif [ -z "$bin" ] || [ ! -x "$bin" ]; then
    if [ -n "${CI:-}" ]; then
      fail "no busfactory binary on PATH or in BUSFACTORY_BIN, and CI is set, so the --allow cross-check cannot be skipped"
    else
      echo "SKIP: no busfactory binary on PATH or in BUSFACTORY_BIN, so the capabilities the wrapper grants are not checked against --allow"
    fi
  else
    accepted=$("$bin" mcp --help 2>/dev/null | awk '
      /^ +--allow </ { on = 1; next }
      on && /^ +-/ { on = 0 }
      on { print }' | tr '\n' ' ' | sed -n 's/.*\[possible values: \([^]]*\)\].*/\1/p' | tr -d ' ')
    if [ -z "$accepted" ]; then
      fail "$bin mcp --help lists no possible values for --allow"
    else
      for c in $(echo "$caps" | tr ',' ' '); do
        case ",$accepted," in
          *",$c,"*) ;;
          *) fail "$wrapper grants '$c' by default, which $bin mcp --allow does not accept" ;;
        esac
      done
    fi
  fi
fi

if [ "$bad" -ne 0 ]; then
  echo "check-claude-plugin: failed"
  exit 1
fi
echo "check-claude-plugin: ok"
