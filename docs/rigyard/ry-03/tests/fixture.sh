#!/usr/bin/env bash
set -u
here=$(cd "$(dirname "$0")" && pwd)
fixture=$(cd "$here/../fixture" && pwd) || { echo "FAIL fixture directory missing"; exit 2; }
[ -f "$fixture/Cargo.toml" ] || { echo "FAIL fixture/Cargo.toml missing"; exit 2; }
work=$(mktemp -d /tmp/ry03-fixture-selftest.XXXXXX)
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

cp -R "$fixture/." "$work/"
cd "$work" || exit 2

cargo test --locked -q -- pass_ >/dev/null 2>&1
check "cargo-pass-exit" "$?" 0

cargo test --locked -q -- fail_one >/dev/null 2>&1
check "cargo-fail-exit" "$?" 101

sh -c 'exit 1'
check "plain-exit-1" "$?" 1

started=$(date +%s)
RY03_SLOW_SECS=2 RY03_RUN_ID=selftest cargo test --locked -q -- slow_one >/dev/null 2>&1
check "slow-exit" "$?" 0
elapsed=$(( $(date +%s) - started ))
[ "$elapsed" -ge 2 ]
check "slow-takes-time" "$?" 0
[ -s /tmp/ry03-canary-selftest ]
check "canary-file-written" "$?" 0
rm -f /tmp/ry03-canary-selftest

RY03_HEAVY_LINES=2000 cargo test --locked -q -- heavy_output --nocapture >"$work/out.txt" 2>"$work/err.txt"
check "heavy-exit" "$?" 0
check "heavy-out-lines" "$(grep -c '^OUT ' "$work/out.txt")" 2000
check "heavy-err-lines" "$(grep -c '^ERR ' "$work/err.txt")" 2000
check "heavy-out-first" "$(grep '^OUT ' "$work/out.txt" | head -1)" "OUT 000000 ünï🦀"
check "heavy-out-last" "$(grep '^OUT ' "$work/out.txt" | tail -1)" "OUT 001999 ünï🦀"
check "heavy-bad-bytes" "$(grep -c -a $'RY03-BAD \xff\xfe end' "$work/out.txt")" 1
last_out=$(grep -an '^OUT ' "$work/out.txt" | tail -1 | cut -d: -f1)
done_line=$(grep -an '^RY03-DONE$' "$work/out.txt" | cut -d: -f1)
[ -n "$done_line" ] && [ "$done_line" -gt "$last_out" ]
check "heavy-done-after-last-out" "$?" 0

cargo test --locked -q -- pass_identity --nocapture >"$work/ident.txt" 2>/dev/null
for key in hostname osrelease pid1 dockerenv containerenv cwd uid run_id; do
  grep -q "^RY03-IDENT $key=" "$work/ident.txt"
  check "ident-$key" "$?" 0
done

printf 'one\n' > tracked.txt
printf 'gone\n' > delete_me.txt
RY03_PAYLOAD_MIB=2 cargo test --locked -q -- edit_files >/dev/null 2>&1
check "edit-exit" "$?" 0
check "edit-tracked" "$(tail -1 tracked.txt)" "edited-by-remote"
[ -f remote_new.txt ]
check "edit-new-file" "$?" 0
[ -f ignored.log ]
check "edit-ignored-file" "$?" 0
[ ! -e delete_me.txt ]
check "edit-deleted" "$?" 0
check "edit-payload-bytes" "$(wc -c < payload.bin | tr -d ' ')" 2097152

cd "$here" && rm -rf "$work"
printf 'passed %s, failed %s\n' "$passes" "$fails"
[ "$fails" -eq 0 ]
