#!/usr/bin/env bash
# Tests for the sharded e2e runner (tools/release-gate/e2e-shards.sh and e2e-lane.sh). Throwaway repos and
# a local stand-in for the container, so no docker, no cargo and no real e2e. Needs bash, git and perl.
set -u
unset E2E_LEDGER E2E_RUNNER E2E_CONF E2E_RETRIES DEVQ_LAB_PRIVILEGED_OK
here=$(cd "$(dirname "$0")" && pwd)
src=$(cd "$here/../.." && pwd)
t=$(/usr/bin/mktemp -d "${TMPDIR:-/tmp}/shards-test.XXXXXX") || exit 1
[ -n "$t" ] && [ -d "$t" ] || exit 1
trap 'rm -rf "$t"' EXIT
fails=0 n=0
ok() { n=$((n + 1)); echo "ok $n - $1"; }
bad() { n=$((n + 1)); fails=$((fails + 1)); echo "not ok $n - $1"; }
check() { name=$1; shift; if "$@" >/dev/null 2>&1; then ok "$name"; else bad "$name"; fi; }
is() { if [ "$2" = "$3" ]; then ok "$1"; else bad "$1 (got '$2', want '$3')"; fi; }

# The stand-in for a container: runs the lane script in the exported tree, here.
cat >"$t/runner.sh" <<'RUN'
#!/bin/sh
# runner <shard> <image> <tree dir> <script>
cd "$3" && sh "$4"
RUN
chmod +x "$t/runner.sh"
export E2E_RUNNER=$t/runner.sh STATE=$t/state

# A fake suite: "suite NAME FAILS" fails its first FAILS calls ever, and logs every call.
cat >"$t/suite" <<'SUITE'
#!/bin/sh
echo "$1" >>"$STATE/calls"
c=$(cat "$STATE/$1.count" 2>/dev/null || echo 0); c=$((c + 1)); echo "$c" >"$STATE/$1.count"
if [ "$c" -le "$2" ]; then echo "not ok 1 - $1 case"; exit 1; fi
[ -n "${3:-}" ] || echo "ok 1 - $1 case"
SUITE
# A fake cargo: tests alpha and beta; beta fails while $STATE/beta.fails is above zero.
cat >"$t/cargo" <<'CARGO'
#!/bin/sh
echo "cargo $*" >>"$STATE/calls"
names="alpha beta"
all="$*"
case "$all" in *"--exact "*) names=${all#*--exact } ;; esac
f=0 p=0
for x in $names; do
  left=$(cat "$STATE/$x.fails" 2>/dev/null || echo 0)
  if [ "$left" -gt 0 ]; then echo $((left - 1)) >"$STATE/$x.fails"; echo "test $x ... FAILED"; f=$((f + 1)); else echo "test $x ... ok"; p=$((p + 1)); fi
done
echo "test result: x. $p passed; $f failed; 0 ignored; 0 measured"
[ $f = 0 ]
CARGO
chmod +x "$t/suite" "$t/cargo"
export PATH="$t:$PATH"

mkrepo() { # dir
  rm -rf "$1" "$STATE"; mkdir -p "$1/tools" "$1/a" "$1/b" "$1/crates/p/src" "$1/crates/p/tests" "$STATE"
  git -C "$1" init -q -b main; git -C "$1" config user.email t@example.com; git -C "$1" config user.name t
  cp -R "$src/tools/release-gate" "$src/tools/release-attest" "$1/tools/"
  echo one >"$1/a/f"; echo one >"$1/b/f"; echo >"$1/crates/p/src/lib.rs"; echo >"$1/crates/p/tests/t.rs"; echo >"$1/crates/p/tests/u.rs"
  cat >"$1/tools/release-gate/e2e-units.conf" <<CONF
image img none
host s1 any
host s2 any
host s3 any
host s4 any
inputs s1 ^a/
inputs s2 ^b/
unit s1 img tap one suite one 0
unit s2 img tap two suite two 0
CONF
  git -C "$1" add -A; git -C "$1" commit -q -m base
  cd "$1" || exit 1
}
conf() { echo "$*" >>tools/release-gate/e2e-units.conf; git commit -qam conf; }
gate() { bash tools/release-gate/e2e-shards.sh "$@"; }
calls() { grep -cx -- "$1" "$STATE/calls" 2>/dev/null || true; }
field() { # unit column : from the last ledger row of a unit
  awk -F'\t' -v u="$1" -v c="$2" '$3 == u { v = $c } END { print v }' .git/release-e2e/shards.tsv
}

mkrepo "$t/r"
gate run >"$t/out" 2>&1; is "a green run exits 0" $? 0
is "every unit has a row" "$(field one 6) $(field two 6)" "pass pass"
gate run >"$t/out" 2>&1
is "a second run on the same tree runs nothing again" "$(calls one) $(calls two)" "1 1"

mkrepo "$t/r"; conf "unit s3 img tap shaky suite shaky 1"
gate run >"$t/out" 2>&1; is "a flaky unit still lets the run finish" $? 0
is "passing on a retry is recorded as flaky, never as pass" "$(field shaky 6) $(field shaky 8)" "flaky 1"
gate status >"$t/out" 2>&1
check "status names the flaky test" grep -q 'flaky .*shaky.*shaky case' "$t/out"

mkrepo "$t/r"; conf "unit s3 img tap broken suite broken 99"
gate run >"$t/out" 2>&1; is "a red unit makes the run exit 3" $? 3
is "retries are bounded: one try and two more" "$(calls broken)" 3
is "and it is recorded as failed with the test name" "$(field broken 6) $(field broken 11)" "fail broken case"
gate resume >"$t/out" 2>&1
is "resume leaves what passed alone and runs what failed" "$(calls one) $(calls two) $(calls broken)" "1 1 6"

mkrepo "$t/r"; conf "unit s3 img tap later suite later 3"
gate run >/dev/null 2>&1; gate resume >"$t/out" 2>&1
is "a failure that passes on resume with nothing changed is flaky" "$(field later 6)" flaky

mkrepo "$t/r"; conf "unit s3 img tap empty suite empty 0 silent"
gate run >"$t/out" 2>&1; is "exit 0 with no test counted is not a pass" $? 3
is "the row says so" "$(field empty 6) $(field empty 11)" "fail (no tests counted)"

mkrepo "$t/r"
gate run >/dev/null 2>&1; old=$(field one 2)
echo two >a/f; git commit -qam fix
gate run >"$t/out" 2>&1
is "after a fix the affected unit runs again and the other does not" "$(calls one) $(calls two)" "2 1"
is "the carried result says which tree it came from" "$(field two 10)" "$old"
gate status >"$t/out" 2>&1
check "status lists what was carried over" grep -q "carried .*two.*${old:0:12}" "$t/out"
echo three >a/f; git commit -qam fix2; gate run >/dev/null 2>&1
is "a twice carried result still names the tree that ran it" "$(field two 10)" "$old"
sed -i.bak 's/suite two 0/suite two 0 ""/' tools/release-gate/e2e-units.conf; rm -f tools/release-gate/e2e-units.conf.bak; git commit -qam cmd
gate run >/dev/null 2>&1
is "a unit whose command changed is not carried over" "$(calls two)" 2

mkrepo "$t/r"
cat >"$t/dies.sh" <<'DIES'
#!/bin/sh
# runs the lane, but the connection drops before the second shard reports
[ "$1" = s2 ] && exit 125
cd "$3" && sh "$4"
DIES
chmod +x "$t/dies.sh"
E2E_RUNNER=$t/dies.sh gate run >"$t/out" 2>&1; is "a lost shard leaves the run incomplete" $? 3
gate resume >/dev/null 2>&1
is "resume runs only the units that never ran" "$(calls one) $(calls two)" "1 1"

mkrepo "$t/r"; conf "cargo s3 p"; conf "inputs s3 ^crates/"
echo 9 >"$STATE/beta.fails"
gate run >"$t/out" 2>&1
is "a cargo target is its own unit" "$(field p::tests/t 6)" fail
check "a retry runs only the failed test" grep -q -- '--test t -- --exact beta' "$STATE/calls"
echo 0 >"$STATE/beta.fails"; : >"$STATE/calls"
gate resume >"$t/out" 2>&1
check "resume asks cargo for the failed test only" grep -q -- '--test t -- --exact beta' "$STATE/calls"
check "and not for the whole target" sh -c "! grep -q -- '--test t\$' '$STATE/calls'"
: >"$STATE/calls"; echo change >crates/p/tests/u.rs; git commit -qam test-only
gate run >/dev/null 2>&1
is "a change to one test file runs that target only" "$(grep -c . "$STATE/calls")" 1

mkrepo "$t/r"; conf "lab s4 lab-one suite lab 0"
gate run >"$t/out" 2>&1; is "lab units are not run without the privileged yes" "$(calls lab)" 0
check "and the run says they are missing" grep -q 'not run .*lab-one' "$t/out"
DEVQ_LAB_PRIVILEGED_OK=1 gate run >/dev/null 2>&1
is "with it they run, once" "$(calls lab)" 1

mkrepo "$t/r"; echo dirt >a/f
gate run >"$t/out" 2>&1; is "a dirty tree is refused" $? 2

echo "$n tests, $fails failed"
[ $fails = 0 ]
