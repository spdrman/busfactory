#!/bin/sh
set -eu
here=$(cd "$(dirname "$0")" && pwd)
binary=${1:?usage: make.sh <busfactory binary built for linux arm64> [out.gif] [arguments...]}
binary=$(cd "$(dirname "$binary")" && pwd)/$(basename "$binary")
out=${2:-depot-demo.gif}
[ $# -ge 2 ] && shift 2 || shift
args=${*:-depot}
if [ -n "${WORK:-}" ]; then
  work=$WORK
else
  work=$(mktemp -d)
  trap 'rm -rf "$work"' EXIT
fi
mkdir -p "$work"
case $out in /*) ;; *) out=$PWD/$out ;; esac
docker run --rm --platform linux/arm64 --cpus 1 --memory 1g \
  -v "$here":/demo:ro -v "$binary":/usr/local/bin/busfactory:ro -v "$work":/out -v "$(dirname "$out")":/gif \
  debian:trixie-slim sh -c '
    set -eu
    export DEBIAN_FRONTEND=noninteractive
    apt-get update -qq
    apt-get install -y -qq --no-install-recommends python3-minimal python3-pil python3-pyte fonts-dejavu-core >/dev/null
    python3 /demo/record.py /out/demo.cast /out/check.txt /usr/local/bin/busfactory '"$args"'
    python3 /demo/render.py /out/demo.cast /gif/'"$(basename "$out")"' 0.6
  '
cat "$work/check.txt"
ls -l "$out"
