#!/usr/bin/env bash
set -uo pipefail
out=${1:?usage: tools/macos-client.sh OUT_DIR}
threshold=15
interval=${BUSFACTORY_MAC_WATCH_SECONDS:-60}
if ! command -v codesign >/dev/null 2>&1; then
  echo "macos-client: this builds on macOS only (codesign was not found)" >&2
  exit 2
fi
case $out in /*) ;; *) out=$PWD/$out ;; esac
cd "$(dirname "$0")/.."

free_percent() {
  if [ -n "${BUSFACTORY_MAC_FREE_PERCENT_FILE:-}" ]; then
    cat "$BUSFACTORY_MAC_FREE_PERCENT_FILE" 2>/dev/null
  else
    memory_pressure -Q | sed -n 's/.*free percentage: \([0-9]*\)%.*/\1/p'
  fi
}

enough_free() {
  case $1 in
    '' | *[!0-9]*) return 1 ;;
  esac
  [ "$1" -ge "$threshold" ]
}

free=$(free_percent)
if ! enough_free "$free"; then
  echo "macos-client: free memory is '$free' percent and the build needs at least $threshold percent free; not building" >&2
  exit 3
fi

commit=$(git rev-parse --short=12 HEAD)
export BUSFACTORY_COMMIT=$commit
started=$(date +%s)
lowest=$free
nice -n 10 cargo build --release --locked -j 2 -p busfactory &
pid=$!
ticks=0
while kill -0 "$pid" 2>/dev/null; do
  sleep 1
  ticks=$((ticks + 1))
  [ "$ticks" -ge "$interval" ] || continue
  ticks=0
  free=$(free_percent)
  if enough_free "$free"; then
    [ "$free" -ge "$lowest" ] || lowest=$free
    continue
  fi
  pkill -P "$pid" 2>/dev/null
  kill "$pid" 2>/dev/null
  wait "$pid" 2>/dev/null
  echo "macos-client: free memory fell to '$free' percent, under $threshold; I stopped the cargo I started, retry with -j 1" >&2
  exit 4
done
wait "$pid"
status=$?
if [ "$status" -ne 0 ]; then
  exit "$status"
fi
elapsed=$(( $(date +%s) - started ))

bin=${CARGO_TARGET_DIR:-target}/release/busfactory
dir=$out/busfactory-macos-$commit
mkdir -p "$dir"
install -m 755 "$bin" "$dir/.busfactory.new"
codesign --verify "$dir/.busfactory.new" 2>/dev/null || codesign --force --sign - "$dir/.busfactory.new"
codesign --verify "$dir/.busfactory.new" || { rm -f "$dir/.busfactory.new"; exit 5; }
mv -f "$dir/.busfactory.new" "$dir/busfactory"
(cd "$dir" && shasum -a 256 busfactory > busfactory.sha256)
echo "macos-client: built $commit in ${elapsed}s, lowest free memory seen $lowest percent; $("$dir/busfactory" --version); staged in $dir, install it yourself, this script does not"
