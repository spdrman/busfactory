#!/usr/bin/env bash
# The #410 experiments: brings the lab up, runs the eNN_ functions of experiments.sh in order, tears the lab
# down, and writes a transcript to docs/depot/data/. Pass numbers to run a subset (00 and 10 always run):
# spike.sh 20 40. Exit status is non-zero on any FAIL or INCONC.
# Env: see lib.sh. DEPOT_LAB_KEEP=1 leaves the lab running afterwards (the TTL still applies).
set -euo pipefail
cd "$(dirname "$0")"
. ./lib.sh
. ./experiments.sh
[ "${DEPOT_LAB_PRIVILEGED_OK:-}" = 1 ] || die "this starts privileged containers; set DEPOT_LAB_PRIVILEGED_OK=1 once the host's owner has agreed"

out=../../docs/depot/data
mkdir -p "$out"
log=$out/410-spike-$(printf '%s' "$DIND_IMAGE" | tr ':/' '--')-$(date -u +%Y%m%dT%H%M%SZ).log
checks=$(/usr/bin/mktemp "/tmp/bf-lab-$LAB_ID.checks.XXXXXX")

main() {
  say "depot Swarm spike, lab $LAB_ID, $DIND_IMAGE"
  show dk version --format 'outer engine {{.Server.Version}} api {{.Server.APIVersion}}'
  # never tear down a lab this run did not start
  ! dk container inspect "$BUS_A" >/dev/null 2>&1 || die "a lab with id $LAB_ID is already up"
  # a host that takes this long over an empty container cannot give answers about timing or recovery
  local t0 took; dk image inspect "$PASSENGER_BASE" >/dev/null 2>&1 || dk pull -q --platform "$PLATFORM" "$PASSENGER_BASE" >/dev/null
  t0=$(date +%s)
  dk run --rm --name "bf-lab-$LAB_ID-preflight" --network none --platform "$PLATFORM" "$PASSENGER_BASE" true
  took=$(( $(date +%s) - t0 ))
  say "preflight: an empty container took ${took}s"
  [ "$took" -le "${DEPOT_LAB_MAX_START:-20}" ] || die "the host is too loaded, not starting the lab (DEPOT_LAB_MAX_START to override)"
  [ "${DEPOT_LAB_KEEP:-}" = 1 ] || trap './down.sh' EXIT
  ./up.sh
  PASSENGER_IMAGE=$(cat "$PASSENGER_IMAGE_FILE")
  local fn want
  for fn in $(declare -F | awk '$3 ~ /^e[0-9][0-9]_/ { print $3 }'); do
    if [ $# -gt 0 ]; then
      for want in 00 10 "$@"; do case $fn in e${want}_*) break ;; esac; want=; done   # 00 and 10 set the scene
      [ -n "$want" ] || continue
    fi
    say ""; say "==== $fn"
    CURRENT=${fn%%_*}
    luggage
    if [ "$fn" != e00_versions_and_capacity ] && ! lab_healthy; then
      check "$CURRENT" INCONC "lab unhealthy before $fn, stopping here"; luggage; break
    fi
    "$fn" || check "$CURRENT" INCONC "the experiment itself stopped early"
    reset_passengers
  done
  say ""; say "==== summary"
  cat "$checks"
}
main "$@" 2>&1 | tee "$log"
echo "transcript: tools/depot-lab/$log"
! grep -qE ' (FAIL|INCONC) ' "$checks"
