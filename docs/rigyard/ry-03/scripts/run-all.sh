#!/usr/bin/env bash
set -u
here=$(cd "$(dirname "$0")" && pwd)
. "$here/lib.sh"
mkdir -p "$RY03_OUT"
for script in 01-destination 02-exitcodes 03-files 04-streams; do
  bash "$here/case-$script.sh"
done
for moment in before-start mid-run writeback; do
  for method in stop-container drop-network kill-ssh; do
    for mode in $RY03_MODES; do
      bash "$here/case-05-disconnect.sh" "$moment" "$method" "$mode"
    done
  done
done
bash "$here/case-06-telemetry.sh"
cat "$RY03_OUT/results.txt"
