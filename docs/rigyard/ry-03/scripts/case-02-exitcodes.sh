#!/usr/bin/env bash
set -u
. "$(dirname "$0")/lib.sh"
mkdir -p "$RY03_OUT" "$RY03_WORK"
for mode in $RY03_MODES; do
  fixture=$(ry03_fresh_fixture "02-exitcodes-${mode#--}")
  cd "$fixture" || exit 2
  while IFS='|' read -r label want cmd; do
    name=02-${label}-${mode#--}
    ry03_guarded_offrig "$name" "$mode" -e "RY03_RUN_ID=ry03-$name" -- $cmd
    got=$(cat "$RY03_OUT/$name/exit.txt")
    class=$(python3 -I "$RY03_ROOT/scripts/classify.py" --brief --exit "$got" "$RY03_OUT/$name/stream.ndjson")
    if [ "$got" = "$want" ] && [ "${class%% *}" = class=REMOTE_EXIT ]; then
      ry03_result "$name" PASS-CANDIDATE "exit $got $class"
    else
      ry03_result "$name" FAIL "want $want got $got $class"
    fi
  done <<'LIST'
cargo-pass|0|cargo test -- pass_
plain-exit-1|1|sh -c exit\ 1
cargo-fail|101|cargo test -- fail_one
LIST
done
name=02-unknown-rig
RY03_RIG=ry03-does-not-exist-$$ ry03_guarded_offrig "$name" --no-daemon -- sh -c true
got=$(cat "$RY03_OUT/$name/exit.txt")
class=$(python3 -I "$RY03_ROOT/scripts/classify.py" --brief --exit "$got" "$RY03_OUT/$name/stream.ndjson")
if [ "$got" = 125 ] && [ "${class%% *}" = class=OFFRIG_ERROR ]; then
  ry03_result "$name" PASS-CANDIDATE "$class"
else
  ry03_result "$name" FAIL "got $got $class"
fi
