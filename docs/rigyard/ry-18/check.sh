#!/bin/sh
set -u
here=$(cd "$(dirname "$0")" && pwd)

check() {
  dir=$1
  cand=$dir/candidates.csv
  meas=$dir/measures.csv
  [ -f "$cand" ] || { echo "missing $cand"; return 1; }
  [ -f "$meas" ] || { echo "missing $meas"; return 1; }
  awk -F, -v measfile="$meas" -v dir="$dir" '
    BEGIN {
      bad = 0
      while ((getline line < measfile) > 0) {
        split(line, m, ",")
        if (m[1] != "id") known[m[1]] = 1
      }
    }
    NR == 1 {
      if ($0 != "id,candidate,origin,evidence_measures,threshold,status,evidence_ref,scheduled") {
        print "candidates.csv: unexpected header"; bad = 1
      }
      next
    }
    {
      rows++
      id = $1
      if (NF != 8) { print id ": expected 8 fields, got " NF; bad = 1; next }
      if ($2 == "" || $3 == "" || $5 == "") { print id ": candidate, origin and threshold must not be empty"; bad = 1 }
      if ($4 == "") { print id ": no measure named as evidence"; bad = 1 }
      n = split($4, ms, ";")
      for (i = 1; i <= n; i++) if (!(ms[i] in known)) { print id ": measure " ms[i] " is not in measures.csv"; bad = 1 }
      if ($6 != "not_recorded" && $6 != "recorded") { print id ": status must be not_recorded or recorded"; bad = 1 }
      if ($8 != "yes" && $8 != "no") { print id ": scheduled must be yes or no"; bad = 1 }
      if ($6 == "recorded" && $7 == "") { print id ": recorded evidence has no reference"; bad = 1 }
      if ($6 == "recorded" && $7 != "" && system("test -f \"" dir "/" $7 "\"") != 0) { print id ": evidence file " $7 " does not exist"; bad = 1 }
      if ($8 == "yes" && ($6 != "recorded" || $7 == "")) { print id ": scheduled before its evidence is recorded"; bad = 1 }
    }
    END {
      if (rows == 0) { print "candidates.csv: no candidates"; bad = 1 }
      exit bad
    }
  ' "$cand" || return 1
  for token in $(grep -o '\bM[0-9][0-9]\b' "$cand" | sort -u); do
    cut -d, -f1 "$meas" | grep -qx "$token" || { echo "$cand: measure $token is not in measures.csv"; return 1; }
  done
  for doc in "$dir"/*.md; do
    [ -f "$doc" ] || continue
    for token in $(grep -o '\bM[0-9][0-9]\b' "$doc" | sort -u); do
      cut -d, -f1 "$meas" | grep -qx "$token" || { echo "$doc: measure $token is not in measures.csv"; return 1; }
    done
  done
  return 0
}

status=0

if check "$here"; then
  echo "ok: $here"
else
  echo "FAIL: $here"
  status=1
fi

for dir in "$here"/fixtures/ok "$here"/fixtures/ok-recorded; do
  if check "$dir" >/dev/null; then echo "ok: fixture $(basename "$dir") passes"; else echo "FAIL: fixture $(basename "$dir") should pass"; status=1; fi
done

for dir in "$here"/fixtures/bad-*; do
  [ -d "$dir" ] || continue
  if check "$dir" >/dev/null; then echo "FAIL: fixture $(basename "$dir") should be refused"; status=1; else echo "ok: fixture $(basename "$dir") is refused"; fi
done

exit $status
