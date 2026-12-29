#!/usr/bin/env bash
out=${1:?output file}
: > "$out"
while true; do
  lsof -nP -i -a -c offrig -c ssh 2>/dev/null | awk 'NR > 1 { print $1, $9 }' | sort -u >> "$out"
  sleep 0.5
done
