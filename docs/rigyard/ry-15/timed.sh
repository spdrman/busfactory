#!/bin/sh
set -eu
HERE=$(pwd)
OUT=${RY15_TIMED_OUT:-/tmp/ry15-timed}
mkdir -p "$OUT"
export RY15_TIMED=1
export RY15_REPS=${RY15_REPS:-10}
sh "$HERE/docs/rigyard/ry-15/run-pilot.sh" wf > "$OUT/wf.log" 2>&1 || echo "wf part failed, see the log"
sh "$HERE/docs/rigyard/ry-15/run-pilot.sh" rust > "$OUT/rust.log" 2>&1 || echo "rust part failed, see the log"
python3 -I "$HERE/tools/rigyard/ry-15/timed_report.py" --logs "$OUT/wf.log" "$OUT/rust.log"
