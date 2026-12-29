#!/usr/bin/env bash
set -u
. "$(dirname "$0")/lib.sh"
mkdir -p "$RY03_OUT" "$RY03_WORK"
for mode in $RY03_MODES; do
  name=03-files-${mode#--}
  fixture=$(ry03_fresh_fixture "$name")
  cd "$fixture" || exit 2
  printf 'local-dirty\n' > tracked.txt
  printf 'local-untracked\n' > untracked.txt
  printf 'local-ignored\n' > ignored.log
  git status --short --ignored > "$RY03_OUT/$name-local-before.txt"
  ry03_guarded_offrig "$name" "$mode" -e "RY03_RUN_ID=ry03-$name" -- cargo test -- edit_files --nocapture
  git status --short --ignored > "$RY03_OUT/$name-local-after.txt"
  for file in tracked.txt untracked.txt ignored.log delete_me.txt remote_new.txt; do
    after=ABSENT
    [ ! -e "$file" ] || after=$(tr '\n' '|' < "$file")
    printf '%s,%s,%s\n' "$file" "$(sed -n "s/^RY03-SEEN $file=//p" "$RY03_OUT/$name/stdout.txt" | head -1)" "$after"
  done > "$RY03_OUT/$name-files.csv"
  ry03_result "$name" RECORDED "see $name-files.csv (file, first line seen remotely, local content after write-back)"
done

for mode in $RY03_MODES; do
  name=03-conflict-${mode#--}
  fixture=$(ry03_fresh_fixture "$name")
  cd "$fixture" || exit 2
  ry03_guarded_offrig_background "$name" "$mode" -e "RY03_RUN_ID=ry03-$name" -- sh -c 'echo RY03-STARTED; sleep 12; echo remote-edit >> tracked.txt'
  if ry03_wait_for "$RY03_OUT/$name/stream.ndjson" RY03-STARTED 120; then
    printf 'local-edit-during-run\n' >> tracked.txt
    ry03_now > "$RY03_OUT/$name/local-edit-at.txt"
  fi
  ry03_finish_background "$name"
  got=$(cat "$RY03_OUT/$name/exit.txt")
  class=$(python3 -I "$RY03_ROOT/scripts/classify.py" --brief --exit "$got" "$RY03_OUT/$name/stream.ndjson")
  if [ "$got" = 124 ] && [ "${class%% *}" = class=WRITEBACK_CONFLICT ]; then
    ry03_result "$name" PASS-CANDIDATE "$class"
  else
    ry03_result "$name" FAIL "want 124 writeback_conflict, got $got $class"
  fi
done
