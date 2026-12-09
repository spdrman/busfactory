#!/bin/sh
# Runs inside one shard's container (or locally for the lab): the units listed in $1, one after another,
# with a bounded automatic retry. Prints one "=== RESULT <nonce>" line per unit as it finishes, so a run
# that dies keeps what it had. Driven by e2e-shards.sh; POSIX sh, some of the images have no bash.
#
# Unit list, tab separated: id, kind, names to restrict to ("-" for all), command.
retries=${E2E_RETRIES:-2}
tab=$(printf '\t')
w=$(mktemp -d)

failed_names() { # kind
  case $1 in
    cargo) sed -n 's/^test \(.*\) \.\.\. FAILED$/\1/p' "$w/log" ;;
    playwright) sed -n 's/^ *[0-9][0-9]*) \[[^]]*\] › \([^ ]*:[0-9]*\):[0-9]* › .*/\1/p' "$w/log" ;;
    tap) sed -n 's/^not ok [0-9]* - //p' "$w/log" ;;
    node) sed -n 's/^ *✖ \(.*\) ([0-9.]*ms)$/\1/p' "$w/log" ;;
  esac | sort -u
}
sum() { awk '{ s += $1 } END { print s + 0 }'; }
counted() { # kind rc
  case $1 in
    cargo) awk '/^test result:/ { for (i = 2; i <= NF; i++) if ($i == "passed;") p += $(i - 1) } END { print p + 0 }' "$w/log" ;;
    playwright) sed -n 's/^ *\([0-9][0-9]*\) passed.*/\1/p' "$w/log" | sum ;;
    tap) grep -c '^ok ' "$w/log" || true ;;
    node) sed -n 's/^[ℹ#] pass \([0-9][0-9]*\)$/\1/p' "$w/log" | sum ;;
    vitest) sed -n 's/^ *Tests  *\([0-9][0-9]*\) passed.*/\1/p' "$w/log" | sum ;;
    *) if [ "$2" = 0 ]; then echo 1; else echo 0; fi ;;
  esac
}
# Extra arguments that restrict a command to the names in a file. Empty means run the whole unit.
only() { # kind file
  [ -s "$2" ] || return 0
  case $1 in
    cargo)
      # a crash is not one test's fault, and a doc test's name has spaces: both run whole
      grep -q 'signal: ' "$w/log" 2>/dev/null && return 0
      grep -q '[^A-Za-z0-9_:]' "$2" && return 0
      printf ' -- --exact %s' "$(tr '\n' ' ' <"$2" | sed 's/ $//')" ;;
    playwright) printf ' --last-failed' ;;
  esac
}
attempt() { # command
  ( eval "$1" ) >"$w/log" 2>&1 </dev/null
  rc=$?
  cat "$w/log"
}
join() { awk 'NR > 1 { printf " ;; " } { printf "%s", $0 }' "$1"; }

while IFS="$tab" read -r id kind names cmd; do
  echo "=== UNIT $id"
  : >"$w/log"
  args=
  if [ "$names" != - ] && [ "$kind" = cargo ]; then
    printf '%s\n' "$names" | awk '{ gsub(/ ;; /, "\n") } 1' >"$w/names"
    args=$(only cargo "$w/names")
  fi
  attempt "$cmd$args"
  # the names no longer exist: say nothing about them, run the whole unit
  if [ -n "$args" ] && [ $rc = 0 ] && [ "$(counted "$kind" 0)" = 0 ]; then attempt "$cmd"; fi
  passed=$(counted "$kind" $rc)
  failed_names "$kind" >"$w/first"
  cp "$w/first" "$w/last"
  used=0
  while [ $rc != 0 ] && [ $used -lt "$retries" ]; do
    used=$((used + 1))
    args=$(only "$kind" "$w/last")
    echo "=== RETRY $used $id$args"
    attempt "$cmd$args"
    if [ $rc = 0 ]; then
      : >"$w/last"
      if [ -z "$args" ]; then passed=$(counted "$kind" 0); else passed=$((passed + $(grep -c . "$w/first" || true))); fi
    else
      failed_names "$kind" >"$w/new"
      [ ! -s "$w/new" ] || cp "$w/new" "$w/last"
    fi
  done
  flaky=
  if [ $rc != 0 ]; then
    status=fail
    failed=$(join "$w/last")
    [ -n "$failed" ] || failed="(exit $rc)"
  else
    status=pass failed=
    if [ $used -gt 0 ]; then
      status=flaky
      flaky=$(join "$w/first")
      [ -n "$flaky" ] || flaky="(whole unit)"
    fi
    case $kind in
      playwright | tap | node | vitest) [ "$passed" -gt 0 ] || { status=fail failed="(no tests counted)"; } ;;
    esac
  fi
  printf '=== RESULT %s\t%s\t%s\t%s\t%s\t%s\t%s\n' "$E2E_NONCE" "$id" "$status" "$passed" "$used" "${failed:--}" "${flaky:--}"
done <"$1"
rm -rf "$w"
