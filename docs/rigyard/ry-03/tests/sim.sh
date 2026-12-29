#!/usr/bin/env bash
set -u
here=$(cd "$(dirname "$0")" && pwd)
root=$(cd "$here/.." && pwd)
work=$(mktemp -d /tmp/ry03-sim.XXXXXX)
fails=0
passes=0

check() {
  if [ "$2" = "$3" ]; then
    passes=$((passes + 1))
  else
    fails=$((fails + 1))
    printf 'FAIL %s\n  want: %s\n  got:  %s\n' "$1" "$3" "$2"
  fi
}

export RY03_ROOT=$root
export RY03_OFFRIG=$root/scripts/offrig-sim.py
export RY03_OUT=$work/out
export RY03_WORK=$work/work
export RY03_SIM_DIR=$work/sim
export RY03_HEAVY_LINES=3000
export RY03_SLOW_SECS=8
export RY03_HOOK_STOP_CONTAINER="touch $RY03_SIM_DIR/down"
export RY03_HOOK_DROP_NET="touch $RY03_SIM_DIR/down"
export RY03_HOOK_RESTORE="rm -f $RY03_SIM_DIR/down"
export RY03_HOOK_REMOTE_PS="echo simulator: no processes"
mkdir -p "$RY03_SIM_DIR" "$RY03_OUT" "$RY03_WORK"

for number in 01-destination 02-exitcodes 03-files 04-streams; do
  bash "$root/scripts/case-$number.sh" > "$work/$number.log" 2>&1
  check "case-$number-exit" "$?" 0
done
for moment in before-start mid-run writeback; do
  for method in stop-container drop-network; do
    for mode in --no-daemon daemon; do
      bash "$root/scripts/case-05-disconnect.sh" "$moment" "$method" "$mode" > "$work/05.log" 2>&1
      check "case-05-$moment-$method-$mode-exit" "$?" 0
    done
  done
done

results=$RY03_OUT/results.txt
check "result-lines" "$(grep -c '^RESULT' "$results")" 27
check "pass-candidates" "$(grep -c 'verdict=PASS-CANDIDATE' "$results")" 13
check "recorded" "$(grep -c 'verdict=RECORDED' "$results")" 14
check "no-fail" "$(grep -c 'verdict=FAIL' "$results")" 0
check "no-local-execution" "$(grep -c 'FAIL-LOCAL-EXECUTION' "$results")" 0
check "conflict-class" "$(grep -c 'class=WRITEBACK_CONFLICT' "$results")" 2
check "files-tracked" "$(grep '^tracked.txt' "$RY03_OUT/03-files-no-daemon-files.csv")" "tracked.txt,local-dirty,local-dirty|edited-by-remote|"
check "files-untracked" "$(grep '^untracked.txt' "$RY03_OUT/03-files-no-daemon-files.csv")" "untracked.txt,local-untracked,local-untracked|"
check "files-deleted" "$(grep '^delete_me.txt' "$RY03_OUT/03-files-no-daemon-files.csv")" "delete_me.txt,gone,ABSENT"
for moment in before-start mid-run writeback; do
  for method in stop-container drop-network; do
    for mode in no-daemon daemon; do
      name=05-$moment-$method-$mode
      check "classified-$name" "$(python3 -I "$root/scripts/classify.py" --brief --exit "$(cat "$RY03_OUT/$name/exit.txt")" "$RY03_OUT/$name/stream.ndjson")" "class=OFFRIG_ERROR terminal_exit=125 error_code=transport_error"
    done
  done
done

. "$root/scripts/lib.sh"
sh -c 'sleep 4' ry03-canary-control &
control=$!
sleep 1
check "canary-control-detected" "$(ry03_local_exec_count control)" 1
kill "$control" 2>/dev/null
wait "$control" 2>/dev/null

grep 'verdict=FAIL' "$results"
rm -rf "$work"
printf 'passed %s, failed %s\n' "$passes" "$fails"
[ "$fails" -eq 0 ]
