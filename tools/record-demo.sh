#!/usr/bin/env bash
set -euo pipefail

STAGE=${1:-gif}
ROOT=$(cd "$(dirname "$0")/.." && pwd)
TARGET=${CARGO_TARGET_DIR:-/tmp/target}
BUSFACTORY=$TARGET/debug/busfactory
DEMO=$ROOT/docs/media/demo
MSGS=$ROOT/crates/busfactory-tui/assets/demo/msgs.jsonl
OUT=$ROOT/docs/media/busfactory-depot.gif
WORK=${WORK:-/tmp/busfactory-demo}
PROMPT=$(sed -n 's/^pub const PROMPT: &str = "\(.*\)";/\1/p' "$ROOT/crates/busfactory-tui/src/demo.rs")

build() { (cd "$ROOT" && cargo build --locked -p busfactory ${BUSFACTORY_FEATURES:+--features "$BUSFACTORY_FEATURES"}); }

msgs() {
  local home=$WORK/home
  rm -rf "$WORK/home" "$WORK/rec"
  mkdir -p "$home/proj/src" "$home/proj/.busfactory/drivers"
  printf '# demo\n\nA tiny project for the recording.\n' >"$home/proj/README.md"
  printf 'fn main() {\n    println!("hello");\n}\n' >"$home/proj/src/main.rs"
  cp "$DEMO"/drivers/*.md "$home/proj/.busfactory/drivers/"
  (
    cd "$home/proj"
    env -u XDG_CONFIG_HOME -u XDG_DATA_HOME -u XDG_STATE_HOME -u XDG_CACHE_HOME -u BUSFACTORY_CONFIG \
      HOME="$home" "$BUSFACTORY" run --json --record "$WORK/rec" --script "$DEMO/script.ron" \
      --instructor fake-large --navigator fake-small "$PROMPT" >"$WORK/out.ndjson" 2>"$WORK/err.txt" \
      || { cat "$WORK/err.txt" >&2; exit 1; }
  )
  cp "$WORK/rec/msgs.jsonl" "$MSGS"
  echo "recorded $(wc -l <"$MSGS") messages"
}

gif() {
  local binary=${1:?usage: record-demo.sh gif <busfactory binary for linux arm64>}
  "$ROOT/tools/depot-demo/make.sh" "$binary" "$OUT"
  python3 -I "$ROOT/tools/demo-gif-check.py" "$OUT" 20 1 2
}

case $STAGE in
  msgs) build; msgs ;;
  gif) gif "$BUSFACTORY" ;;
  *) echo "usage: $0 msgs | gif" >&2; exit 2 ;;
esac
