#!/usr/bin/env bash
set -euo pipefail

AGG_VERSION=v1.7.0
AGG_SHA256=593122aced7f11b367e397c06061eaadb7bd6ef7acde16832a3138d70105d26c
FONT="DejaVu Sans Mono"
WORK=${WORK:-/tmp/busfactory-tui-gif}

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
      curl -fsSL -o "$WORK/agg" "https://github.com/asciinema/agg/releases/download/$AGG_VERSION/agg-x86_64-unknown-linux-musl"
      echo "$AGG_SHA256  $WORK/agg" | sha256sum -c -
      chmod +x "$WORK/agg"
      export PATH=$WORK:$PATH
    fi
    fc-list | grep -q "$FONT" || { apt-get update -qq && apt-get install -y -qq --no-install-recommends fonts-dejavu-core >/dev/null; }
    agg --font-family "$FONT" --font-size 15 --quiet --fps-cap 10 --last-frame-duration 1 "$in" "$out"
    echo "wrote $out"
    ;;
  *) echo "usage: $0 rec|gif ..." >&2; exit 2 ;;
esac
