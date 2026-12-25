#!/bin/sh
# The real-webview measurement of #310: the release app in WebKitGTK 4.1 under Xvfb with software
# rendering, driven through tauri-driver. Run it inside the desktop image (desktop/Dockerfile.linux)
# with a throwaway copy of the repository as the working directory, on 4 cpus:
#
#   docker run --rm --platform linux/amd64 --cpus 4 -v <copy>:/work -w /work <image> sh tools/desktop/measure-310.sh
#
# PHASE=build and then PHASE=measure, with CARGO_TARGET_DIR on a volume both containers mount, keep
# the compiling out of the timed run. SPECS picks the datasets ("small:3 large-nested:500").
#
# It installs the WebKit driver into the container, so use --rm. The Xvfb numbers get twice every
# primary target and track regressions only: they cannot pass or fail the gate on their own.
set -eu
root=$(pwd)
export CARGO_TARGET_DIR=${CARGO_TARGET_DIR:-/tmp/target}
apt-get update >/dev/null && apt-get install -y --no-install-recommends webkit2gtk-driver >/dev/null
command -v tauri-driver >/dev/null || [ -x "$CARGO_TARGET_DIR/tauri-driver/bin/tauri-driver" ] || cargo +1.90 install tauri-driver --version "${TAURI_DRIVER_VERSION:-2.0.5}" --locked --root "$CARGO_TARGET_DIR/tauri-driver" >/tmp/tauri-driver.log 2>&1 ||
  { tail -20 /tmp/tauri-driver.log; exit 1; }
echo "tauri-driver installed"
export PATH="$CARGO_TARGET_DIR/tauri-driver/bin:$PATH" RUSTC_WRAPPER=${RUSTC_WRAPPER:-}
phase=${PHASE:-all}
data=$CARGO_TARGET_DIR/datasets-310
if [ "$phase" != measure ]; then
( cd shared-ui && npm ci --no-audit --no-fund >/dev/null && npm run build >/dev/null )
( cd desktop && npm ci --no-audit --no-fund >/dev/null && npx tauri build --no-bundle -- --locked )
rm -rf "$data"
BUSFACTORY_DATASETS=$data cargo +1.89 test -p busfactory-bridge --locked --release --test deltas_310 -- --ignored write_measurement_datasets_310
mkdir -p "$data/small" && cp fixtures/claude-code/traces-284/07-deleg/events.jsonl "$data/small/"
fi
[ "$phase" = build ] && exit 0
rm -rf /tmp/state

export WEBKIT_DISABLE_SANDBOX_THIS_IS_DANGEROUS=1 WEBKIT_DISABLE_COMPOSITING_MODE=1 \
  LIBGL_ALWAYS_SOFTWARE=1 GDK_BACKEND=x11 NO_AT_BRIDGE=1 DISPLAY=:99
Xvfb :99 -screen 0 1280x800x24 >/dev/null 2>&1 &
sleep 2
echo "host: $(uname -m), $(nproc) cpus visible, $(grep -m1 'model name' /proc/cpuinfo | cut -d: -f2)"
echo "webview: webkit2gtk-4.1 $(dpkg-query -W -f='${Version}' libwebkit2gtk-4.1-0), Xvfb, software rendering"
echo "commit: ${COMMIT:-unknown}, $(date -u +%FT%TZ)"

port=4444
for spec in ${SPECS:-small:3 medium-flat:50 medium-nested:50 large-flat:500 large-nested:500}; do
  name=${spec%:*} drivers=${spec#*:}
  runs=/tmp/state/$name/busfactory/traces
  for i in 1 2 3 4 5; do mkdir -p "$runs/run-$i" && cp "$data/$name/events.jsonl" "$runs/run-$i/"; done
  # A port pair of its own, so a driver that is slow to die can't be mistaken for the new one.
  port=$((port + 2))
  XDG_STATE_HOME=/tmp/state/$name XDG_CACHE_HOME=/tmp/cache dbus-run-session -- tauri-driver --port $port --native-port $((port + 1000)) >/tmp/driver-$name.log 2>&1 &
  driver=$!
  sleep 3
  DRIVER_PORT=$port node "$root/tools/desktop/measure-310.mjs" "$name" "$drivers" "$runs" "$CARGO_TARGET_DIR/release/busfactory-desktop" ||
    { echo "$name: failed"; tail -20 /tmp/driver-$name.log; }
  kill $driver 2>/dev/null || true
  # By exact name: the driver's own children outlive it.
  for p in busfactory-desk tauri-driver WebKitWebDriver; do pkill -x "$p" 2>/dev/null || true; done
  sleep 2
done
