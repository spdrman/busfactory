#!/bin/sh
# #313: builds the app and drives the real shell through tauri-driver under a virtual X server.
# Run inside e2e/shell/Dockerfile with the repository mounted, from anywhere:
#   sh desktop/e2e/shell/run.sh
set -eu
desktop=$(cd "$(dirname "$0")/../.." && pwd)
cd "$desktop/../shared-ui"
[ -d node_modules/typescript ] || npm ci --no-audit --no-fund
npm run build >/dev/null
cd "$desktop"
[ -d node_modules/@tauri-apps/cli ] || npm ci --no-audit --no-fund
npx tauri build --debug --no-bundle -- --locked

# bubblewrap cannot make user namespaces in a plain container, so the WebKit sandbox is off here.
export WEBKIT_DISABLE_SANDBOX_THIS_IS_DANGEROUS=1 WEBKIT_DISABLE_COMPOSITING_MODE=1 \
       LIBGL_ALWAYS_SOFTWARE=1 GDK_BACKEND=x11 NO_AT_BRIDGE=1
export HOME=/tmp/shell-home XDG_STATE_HOME=/tmp/shell-home/state XDG_CACHE_HOME=/tmp/shell-home/cache
mkdir -p "$XDG_STATE_HOME/aibus/traces/run-delegation"
cp ../fixtures/claude-code/traces-284/11-foreground.hooks/events.jsonl "$XDG_STATE_HOME/aibus/traces/run-delegation/"
export APP="${CARGO_TARGET_DIR:-$desktop/src-tauri/target}/debug/aibus-desktop"
xvfb-run -a dbus-run-session -- node --test --test-reporter=spec e2e/shell/shell-313.mjs
