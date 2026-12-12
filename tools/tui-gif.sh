#!/usr/bin/env bash
# Turns a recording of the TUI into an animated GIF, so a TUI change can carry one (#539).
#
#   tools/tui-gif.sh rec <out.cast> [cols rows] -- <command...>
#       records the command in a pseudo-terminal with asciinema (it has to be installed; nothing
#       here installs it). The default size is 98x40, the size of the README demo.
#   tools/tui-gif.sh gif <in.cast> <out.gif>
#       renders any asciicast (from rec, from asciinema, from tools/demo-cast.py) with agg.
#
# agg is the same release binary tools/record-demo.sh uses; its version and SHA-256 are read from
# that script, so there is one pin. Run it in a build container, never on a host, as the demo does
# (docs/media/README.md). The GIF is checked with tools/demo-gif-check.py for size only.
set -euo pipefail

ROOT=$(cd "$(dirname "$0")/.." && pwd)
WORK=${WORK:-/tmp/busfactory-tui-gif}
FONT="DejaVu Sans Mono"

case ${1:-} in
  rec)
    out=${2:?usage: tui-gif.sh rec <out.cast> [cols rows] -- <command...>}
    shift 2
    cols=98 rows=40
    if [ "${1:-}" != -- ]; then cols=${1:?}; rows=${2:?}; shift 2; fi
    [ "${1:-}" = -- ] || { echo "missing -- before the command" >&2; exit 2; }
    shift
    command -v asciinema >/dev/null || { echo "asciinema is not installed" >&2; exit 1; }
    asciinema rec --overwrite --cols "$cols" --rows "$rows" --command "$*" "$out"
    ;;
  gif)
    in=${2:?usage: tui-gif.sh gif <in.cast> <out.gif>}
    out=${3:?usage: tui-gif.sh gif <in.cast> <out.gif>}
    mkdir -p "$WORK"
    if ! command -v agg >/dev/null; then
      version=$(sed -n 's/^AGG_VERSION=//p' "$ROOT/tools/record-demo.sh")
      sha=$(sed -n 's/^AGG_SHA256=//p' "$ROOT/tools/record-demo.sh")
      curl -fsSL -o "$WORK/agg" "https://github.com/asciinema/agg/releases/download/$version/agg-x86_64-unknown-linux-musl"
      echo "$sha  $WORK/agg" | sha256sum -c -
      chmod +x "$WORK/agg"
      export PATH=$WORK:$PATH
    fi
    fc-list | grep -q "$FONT" || { apt-get update -qq && apt-get install -y -qq --no-install-recommends fonts-dejavu-core >/dev/null; }
    agg --font-family "$FONT" --font-size 15 --quiet --fps-cap 10 --last-frame-duration 1 "$in" "$out"
    echo "wrote $out"
    ;;
  *) echo "usage: $0 rec|gif ..." >&2; exit 2 ;;
esac
