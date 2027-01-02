#!/usr/bin/env bash
set -euo pipefail
cd "$(dirname "$0")"
for n in before after; do
  WORK=/tmp/busfactory-tui-gif bash ../../../tools/tui-gif.sh gif "$n.cast" "$n.gif" >&2
  echo "=====GIF $n"
  base64 < "$n.gif"
done
