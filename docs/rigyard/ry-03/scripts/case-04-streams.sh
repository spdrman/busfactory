#!/usr/bin/env bash
set -u
. "$(dirname "$0")/lib.sh"
mkdir -p "$RY03_OUT" "$RY03_WORK"
lines=${RY03_HEAVY_LINES:-200000}
for mode in $RY03_MODES; do
  name=04-streams-${mode#--}
  fixture=$(ry03_fresh_fixture "$name")
  cd "$fixture" || exit 2
  ry03_guarded_offrig "$name" "$mode" -e "RY03_RUN_ID=ry03-$name" -e "RY03_HEAVY_LINES=$lines" -- cargo test -- heavy_output --nocapture
  got=$(cat "$RY03_OUT/$name/exit.txt")
  python3 -I "$RY03_ROOT/scripts/check-streams.py" "$lines" "$RY03_OUT/$name" > "$RY03_OUT/$name/stream-check.txt"
  check=$?
  cat "$RY03_OUT/$name/stream-check.txt"
  if [ "$got" = 0 ] && [ "$check" = 0 ]; then
    ry03_result "$name" PASS-CANDIDATE "exit 0, stream checks clean"
  else
    ry03_result "$name" FAIL "exit $got, stream check status $check"
  fi
done
