#!/usr/bin/env bash
# The full end to end run of a release, in shards, with a ledger it can carry on from.
#
#   tools/release-gate/e2e-shards.sh run    [--shard s]...   run what this tree still needs
#   tools/release-gate/e2e-shards.sh resume [--shard s]...   the same thing, for after a failure or a fix
#   tools/release-gate/e2e-shards.sh plan   [--shard s]...   say what would run, run nothing
#   tools/release-gate/e2e-shards.sh status                  results for this tree: failed, flaky, carried, missing
#
# Units and shards are in e2e-units.conf. Shards run side by side, each in a fenced container behind a
# slot of /Users/rom/workspace/slot-run.sh. The ledger ($(git rev-parse --git-common-dir)/release-e2e/shards.tsv,
# E2E_LEDGER overrides) has one row per unit per tree: time, tree, unit, shard, host, status
# (pass, flaky, fail), passed, retries, command hash, carried from, failed names, flaky names.
#
# A unit that passed on this tree is not run again. After a commit, a unit whose inputs did not change is
# carried over (the row names the tree that really ran it) and a unit whose inputs did change runs whole.
# A failed unit that nothing touched runs again, for cargo only the failed tests; if it passes it is
# recorded as flaky. Anything that needed a retry is flaky, never pass. Retries: E2E_RETRIES, default 2.
# The lab shard starts privileged containers, so it only runs with DEPOT_LAB_PRIVILEGED_OK=1.
#
# E2E_RUNNER=<cmd> replaces the container (tests only): <cmd> <shard> <image ref> <tree dir> <script>.
# Exit: 0 every unit passed or was flaky, 3 something failed or has not run, 2 refused.
set -euo pipefail
cd "$(git rev-parse --show-toplevel)"
. tools/release-gate/lib.sh
DH=${DH_SH:-/Users/rom/workspace/dh.sh}
SLOT=${SLOT_SH:-/Users/rom/workspace/slot-run.sh}
CONF=${E2E_CONF:-tools/release-gate/e2e-units.conf}
PREFIX=${E2E_VOLUME_PREFIX:-busfactory-e2e}
TIMEOUT=${E2E_TIMEOUT:-14400}
unset DH_UNFENCED
refuse() { echo "refused: $1" >&2; exit 2; }
tab=$(printf '\t')

# __container <image> <job> <tree dir> <script> <volumes...>: runs under a slot, SLOT_HOST is set.
if [ "${1:-}" = __container ]; then
  shift; image=$1 job=$2 dir=$3 script=$4; shift 4
  case $SLOT_HOST in nas) cpus=4 mem=8g ;; mars) cpus=4 mem=6g ;; *) cpus=2 mem=4g ;; esac
  echo "=== HOST $SLOT_HOST"
  "$DH" push "$SLOT_HOST" "$job" "$dir" >/dev/null
  rc=0
  DH_CPUS=$cpus DH_MEMORY=$mem DH_CACHE_VOLUMES="$*" "$DH" run "$SLOT_HOST" "$job" "$image" sh -c "$(cat "$script")" || rc=$?
  "$DH" clean "$SLOT_HOST" "$job" >/dev/null 2>&1 || true
  exit $rc
fi

verb=${1:-}; [ $# -eq 0 ] || shift
case $verb in run | resume | plan | status) ;; *) echo "usage: e2e-shards.sh run|resume|plan|status [--shard s]..." >&2; exit 2 ;; esac
want=
while [ $# -gt 0 ]; do
  case $1 in --shard) want="$want $2"; shift 2 ;; *) refuse "unknown option $1" ;; esac
done
[ -z "$(git status --porcelain)" ] || refuse "the tree is dirty; a result has to name a tree"
[ -f "$CONF" ] || refuse "no $CONF"
tree=$(tree_key HEAD)
commit=$(git rev-parse HEAD)
mkdir -p "$(stamp_dir)"
ledger=${E2E_LEDGER:-$(stamp_dir)/shards.tsv}
touch "$ledger"
work=$(/usr/bin/mktemp -d "${TMPDIR:-/tmp}/e2e-shards.XXXXXX") || refuse "could not make a temp directory"
trap 'rm -rf "$work"' EXIT
trap 'exit 130' INT TERM

conf() { # word key... : the rest of the first line that starts with them
  awk -v k="$*" 'index($0, k " ") == 1 { print substr($0, length(k) + 2); exit }' "$CONF"
}
hash_of() { printf '%s' "$1" | sha256 | cut -c1-12; }

# One line per unit: shard, image, kind, id, command hash, command.
units() {
  local word rest shard image kind id cmd pkg f dir glob
  while read -r word rest; do
    case $word in
      unit) read -r shard image kind id cmd <<<"$rest"; emit ;;
      lab) read -r shard id cmd <<<"$rest"; image=host kind=lab; emit ;;
      cargo)
        read -r shard pkg <<<"$rest"; image=rust kind=cargo
        git ls-tree -r --name-only HEAD -- "crates/$pkg" >"$work/files"
        if grep -qx "crates/$pkg/src/lib.rs" "$work/files"; then
          id=$pkg::lib cmd="cargo test --locked --no-fail-fast -p $pkg --lib"; emit
          id=$pkg::doc cmd="cargo test --locked --no-fail-fast -p $pkg --doc"; emit
        fi
        if grep -qE "^crates/$pkg/src/(main\.rs|bin/)" "$work/files"; then
          id=$pkg::bins cmd="cargo test --locked --no-fail-fast -p $pkg --bins"; emit
        fi
        for f in $(sed -nE "s#^crates/$pkg/tests/([^/]+)(\.rs|/main\.rs)\$#\1#p" "$work/files"); do
          id=$pkg::tests/$f cmd="cargo test --locked --no-fail-fast -p $pkg --test $f"; emit
        done ;;
      specs)
        read -r shard image dir glob <<<"$rest"; kind=playwright
        for f in $(git ls-tree -r --name-only HEAD -- "$dir" | grep -E "^$dir/e2e/$glob\$"); do
          id=${f#"$dir"/e2e/} cmd="cd $dir && npx playwright test -c e2e/playwright.config.ts $id"; emit
        done ;;
    esac
  done <"$CONF"
}
emit() { printf '%s\t%s\t%s\t%s\t%s\t%s\n' "$shard" "$image" "$kind" "$id" "$(hash_of "$cmd")" "$cmd"; }

# the last ledger row of a unit, on a given tree or on any ("")
row() { # unit hash tree
  awk -F'\t' -v u="$1" -v h="$2" -v t="$3" '$3 == u && $9 == h && (t == "" || $2 == t) { r = $0 } END { print r }' "$ledger"
}

# Did anything between two trees reach this unit?
affected() { # old shard kind unit
  local re path pkg first
  re=$(conf inputs "$2")
  git diff --name-only "$1" "$tree" >"$work/changed" 2>/dev/null || return 0   # the old tree is gone: assume yes
  while IFS= read -r path; do
    if [ "$3" = cargo ]; then
      pkg=${4%%::*}
      # one test file is one target's business
      if [[ $path =~ ^crates/([^/]+)/tests/([^/]+)\.rs$ ]]; then
        [ "$4" = "${BASH_REMATCH[1]}::tests/${BASH_REMATCH[2]}" ] && return 0
        continue
      fi
      # docs and scripts reach only the packages that name them
      case $path in
        docs/* | tools/* | tests/installers/* | .github/* | .githooks/* | packaging/* | Formula/* | *.md | install.*)
          case $path in */*) first=${path%%/*}/ ;; *) first=$path ;; esac
          [[ $path == crates/* ]] || { git grep -qF "$first" HEAD -- "crates/$pkg" && return 0; continue; } ;;
      esac
    fi
    # a shard with no inputs line is reached by everything
    if [ -z "$re" ] || [[ $path =~ $re ]]; then return 0; fi
  done <"$work/changed"
  return 1
}

record() { # tree unit shard host status passed retries hash from failed flaky
  local IFS="$tab"
  printf '%s\t%s\n' "$(date -u +%Y-%m-%dT%H:%M:%SZ)" "$*" >>"$ledger"
}

units >"$work/units"
[ -s "$work/units" ] || refuse "$CONF lists no units"

if [ $verb = status ]; then
  total=0 good=0 bad=0
  while IFS="$tab" read -r shard image kind id h cmd; do
    [ -z "$want" ] || [[ " $want " == *" $shard "* ]] || continue
    total=$((total + 1))
    r=$(row "$id" "$h" "$tree")
    if [ -z "$r" ]; then echo "not run  $shard  $id"; bad=$((bad + 1)); continue; fi
    IFS="$tab" read -r _ _ _ _ host st passed used _ from failed flaky <<<"$r"
    [ "$from" = - ] || echo "carried  $shard  $id  from ${from:0:12}"
    case $st in
      pass) good=$((good + 1)) ;;
      flaky) good=$((good + 1)); echo "flaky    $shard  $id  ($used retries on $host): $flaky" ;;
      *) bad=$((bad + 1)); echo "FAILED   $shard  $id  on $host: $failed" ;;
    esac
    [ "$st" != pass ] || [ "$passed" != 0 ] || echo "no tests $shard  $id"
  done <"$work/units"
  awk -F'\t' -v t="$tree" '$2 == t { last[$3] = $0 } END { for (u in last) { split(last[u], f, "\t"); p += f[7]; s[f[6]]++ }
    printf "tests passed: %d; units pass %d, flaky %d, fail %d\n", p, s["pass"], s["flaky"], s["fail"] }' "$ledger"
  echo "tree $tree: $good of $total units good, $bad failed or missing"
  [ $bad = 0 ] && exit 0 || exit 3
fi

: >"$work/groups"
: >"$work/retried"
while IFS="$tab" read -r shard image kind id h cmd; do
  [ -z "$want" ] || [[ " $want " == *" $shard "* ]] || continue
  names=- why=new
  r=$(row "$id" "$h" "$tree")
  if [ -n "$r" ]; then
    IFS="$tab" read -r _ _ _ _ _ st _ _ _ _ failed _ <<<"$r"
    [ "$st" = fail ] || continue
    names=$failed why="failed before"
  else
    r=$(row "$id" "$h" "")
    if [ -n "$r" ]; then
      IFS="$tab" read -r _ old _ _ host st passed used _ from failed flaky <<<"$r"
      if affected "$old" "$shard" "$kind" "$id"; then why="inputs changed since ${old:0:12}"
      elif [ "$st" = fail ]; then names=$failed why="failed before"
      else
        [ "$from" != - ] || from=$old
        [ $verb = plan ] && { echo "carry $shard $id from ${from:0:12}"; continue; }
        record "$tree" "$id" "$shard" "$host" "$st" "$passed" "$used" "$h" "$from" "$failed" "$flaky"
        continue
      fi
    fi
  fi
  if [ $kind = lab ] && [ "${DEPOT_LAB_PRIVILEGED_OK:-}" != 1 ]; then
    echo "not run $shard $id: needs DEPOT_LAB_PRIVILEGED_OK=1"
    continue
  fi
  [ $verb = plan ] && { echo "run $shard $id ($why)"; continue; }
  [ "$why" != "failed before" ] || printf '%s\t%s\n' "$id" "$names" >>"$work/retried"
  case $names in "("*) names=- ;; esac
  printf '%s\t%s\t%s\t%s\n' "$id" "$kind" "$names" "$cmd" >>"$work/$shard.$image.units"
  grep -qx "$shard $image" "$work/groups" || echo "$shard $image" >>"$work/groups"
done <"$work/units"
[ $verb != plan ] || exit 0

mkdir "$work/tree"
export_tree . "$tree" "$work/tree" || refuse "could not copy the tree out of git"
logs=$(stamp_dir)/shard-logs/${tree:0:12}
mkdir -p "$logs"

run_group() { # shard image
  local shard=$1 image=$2 nonce script ref sel host=local volumes v log
  nonce=$(new_nonce)
  script=$work/$shard.$image.sh
  ref=$(eval "echo \${E2E_IMAGE_$image:-}")
  [ -n "$ref" ] || ref=$(conf image "$image")
  sel=$(eval "echo \${E2E_HOST_$shard:-}")
  [ -n "$sel" ] || sel=$(conf host "$shard")
  log=$logs/$shard.$image.$nonce.log
  {
    echo "export E2E_NONCE=$nonce E2E_RETRIES=${E2E_RETRIES:-2} E2E_COMMIT=$commit E2E_TREE=$tree CARGO_TERM_COLOR=never NO_COLOR=1 CI=1"
    echo "u=\$(mktemp)"
    echo "cat >\"\$u\" <<'E2E_UNITS'"
    cat "$work/$shard.$image.units"
    echo E2E_UNITS
    conf setup "$shard" "$image" | sed 's/.*/{ &; } || exit 70/'
    echo 'set -- "$u"'
    cat tools/release-gate/e2e-lane.sh
  } >"$script"
  volumes=
  for v in $(conf volumes "$image"); do v=${v//%p/$PREFIX}; volumes="$volumes ${v//%s/$shard}"; done
  echo "e2e: shard $shard, image $image, $(grep -c . "$work/$shard.$image.units") units, log $log" >&2
  {
    if [ -n "${E2E_RUNNER:-}" ]; then "$E2E_RUNNER" "$shard" "$ref" "$work/tree" "$script"
    elif [ "$image" = host ]; then
      # the lab scripts drive docker themselves, from the exported tree
      DEPOT_LAB_ID=${DEPOT_LAB_ID:-rel} DEPOT_LAB_SUBNET=${DEPOT_LAB_SUBNET:-10.231.55} DEPOT_LAB_TARGET_VOLUME=${DEPOT_LAB_TARGET_VOLUME:-$PREFIX-lab-target} \
        DEPOT_LAB_DOCKER="${DEPOT_LAB_DOCKER:-$DH d $sel}" "$SLOT" "$sel" "$TIMEOUT" -- sh -c 'echo "=== HOST $SLOT_HOST"; cd "$1" && sh "$2"' lab "$work/tree" "$script"
    else
      # shellcheck disable=SC2086
      "$SLOT" "$sel" "$TIMEOUT" -- bash tools/release-gate/e2e-shards.sh __container "$ref" "e2e-$shard-$nonce" "$work/tree" "$script" $volumes
    fi
  } 2>&1 | tee "$log" | while IFS= read -r line; do
    case $line in
      "=== HOST "*) host=${line#=== HOST } ;;
      "=== RESULT $nonce$tab"*)
        IFS="$tab" read -r _ id st passed used failed flaky <<<"$line"
        h=$(awk -F'\t' -v u="$id" '$4 == u { print $5 }' "$work/units")
        before=$(awk -F'\t' -v u="$id" '$1 == u { print $2 }' "$work/retried")
        # it failed earlier, nothing it reads has changed, and now it passes: that is a flaky test
        if [ -n "$before" ] && [ "$st" = pass ]; then st=flaky flaky=$before; fi
        record "$tree" "$id" "$shard" "$host" "$st" "$passed" "$used" "$h" - "$failed" "$flaky"
        echo "e2e: $shard $id $st ($passed passed, $used retries)" >&2 ;;
    esac
  done || true
}

for shard in $(cut -d' ' -f1 "$work/groups" | awk '!seen[$0]++'); do
  ( for image in $(awk -v s="$shard" '$1 == s { print $2 }' "$work/groups"); do run_group "$shard" "$image"; done ) &
done
wait
sargs=
for s in $want; do sargs="$sargs --shard $s"; done
# shellcheck disable=SC2086
E2E_LEDGER=$ledger bash tools/release-gate/e2e-shards.sh status $sargs
