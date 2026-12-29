#!/usr/bin/env bash
set -u
. "$(dirname "$0")/lib.sh"
ry03_quiet_env
cd "${RY03_WORK:?}" || exit 2
for dir in */; do
  [ -d "$dir/.git" ] || continue
  (cd "$dir" && "$RY03_OFFRIG" sandbox rm --rig "$RY03_RIG" 2>&1)
done
"$RY03_OFFRIG" snap ls --rig "$RY03_RIG" 2>&1
printf 'remove snapshots listed above with: offrig snap rm <name> --rig %s\n' "$RY03_RIG"
"$RY03_OFFRIG" daemon stop 2>&1
"$RY03_OFFRIG" rig rm "$RY03_RIG" 2>&1
