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
export HOME=/tmp/shell-home XDG_STATE_HOME=/tmp/shell-home/state XDG_CACHE_HOME=/tmp/shell-home/cache \
       XDG_CONFIG_HOME=/tmp/shell-home/config XDG_DATA_HOME=/tmp/shell-home/data
mkdir -p "$XDG_STATE_HOME/busfactory/traces/run-delegation"
cp ../fixtures/claude-code/traces-284/11-foreground.hooks/events.jsonl "$XDG_STATE_HOME/busfactory/traces/run-delegation/"
export APP="${CARGO_TARGET_DIR:-$desktop/src-tauri/target}/debug/busfactory-desktop"

# The exit gate needs the command the app starts and an extension with a CLI behind it. The command
# is the one from this tree, built apart from the app so the app finds it on PATH only. The CLI is a
# stand-in: it answers --version and --help as codex 0.167.0 did and plays a recorded stream.
repo=$(cd "$desktop/.." && pwd)
ws="${CARGO_TARGET_DIR:-$repo/target}/workspace"
(cd "$repo" && CARGO_TARGET_DIR="$ws" cargo +1.89 build -p busfactory --locked)
bin="$HOME/bin"
mkdir -p "$bin" "$HOME/project/.busfactory"
chmod 755 "$bin"
cp "$repo/fixtures/codex/cli-0.167.0/version.txt" "$repo/fixtures/codex/cli-0.167.0/help.txt" "$bin/"
cp "$repo/examples/extensions/codex/fixtures/basic.jsonl" "$bin/stream.jsonl"
cat > "$bin/codex" <<EOF
#!/bin/sh
case "\$1" in --version) cat "$bin/version.txt"; exit 0;; --help) cat "$bin/help.txt"; exit 0;; esac
case "\$(cat)" in *slow*) sleep 60;; esac
cat "$bin/stream.jsonl"
EOF
# The lead of a workflow run is a model, so the stand-in command adds the scripted one tests use.
printf '[Text("done"), Stop(EndTurn)]' > "$HOME/lead.ron"
cat > "$bin/busfactory" <<EOF
#!/bin/sh
# The app calls: --cwd DIR workflow run|resume ...
dir=\$2 verb=\$4
shift 4
exec "$ws/debug/busfactory" --cwd "\$dir" workflow "\$verb" --script "$HOME/lead.ron" "\$@"
EOF
chmod 755 "$bin/codex" "$bin/busfactory"
export PATH="$bin:$PATH"
"$ws/debug/busfactory" extensions --registry "$HOME/registry" publish "$repo/examples/extensions/codex"
"$ws/debug/busfactory" extensions --registry "$HOME/registry" install org.devshell.busfactory.codex-cli

export PROJECT="$HOME/project"
xvfb-run -a dbus-run-session -- node --test --test-reporter=spec e2e/shell/shell-313.mjs
