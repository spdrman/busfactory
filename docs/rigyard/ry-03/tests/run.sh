#!/usr/bin/env bash
set -u
here=$(cd "$(dirname "$0")" && pwd)
root=$(cd "$here/.." && pwd)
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

for expect in "$here"/cases/*.expect; do
  name=$(basename "$expect" .expect)
  read -r exit_arg want < "$expect"
  got=$(python3 -I "$root/scripts/classify.py" --brief --exit "${exit_arg#exit=}" "$here/cases/$name.ndjson" 2>&1)
  check "classify:$name" "$got" "$want"
done

. "$root/scripts/lib.sh"
while read -r verdict args; do
  [ -n "$verdict" ] || continue
  if ry03_argv_ok $args 2>/dev/null; then got=ok; else got=reject; fi
  check "guard:$verdict:$args" "$got" "$verdict"
done < "$here/guard.cases"

for script in "$root"/scripts/*.sh "$here"/*.sh; do
  bash -n "$script" 2>/dev/null
  rc=$?
  check "syntax:$(basename "$script")" "$rc" 0
  found=$(grep -nE '^[[:space:]]*#' "$script" | grep -vE '^1:#!' | head -1)
  check "no-comments:$(basename "$script")" "$found" ""
done

for script in "$root"/scripts/case-0[1-5]-*.sh; do
  grep -q 'ry03_guarded_offrig' "$script"
  rc=$?
  check "guarded:$(basename "$script")" "$rc" 0
  grep -qE '(^|[^_a-z])offrig run' "$script"
  rc=$?
  check "no-bare-offrig-run:$(basename "$script")" "$rc" 1
done

printf 'passed %s, failed %s\n' "$passes" "$fails"
[ "$fails" -eq 0 ]
