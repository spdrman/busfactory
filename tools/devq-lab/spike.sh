#!/usr/bin/env bash
# The #410 experiments: brings the lab up, runs each experiments/NN-*.sh, tears the lab down, and writes a
# transcript to docs/devq/data/. Pass names to run a subset: spike.sh 20 40
# Env: see lib.sh. DEVQ_LAB_KEEP=1 leaves the lab running afterwards (the TTL still applies).
set -euo pipefail
cd "$(dirname "$0")"
. ./lib.sh
. ./experiments.sh
[ "${DEVQ_LAB_PRIVILEGED_OK:-}" = 1 ] || die "this starts privileged containers; set DEVQ_LAB_PRIVILEGED_OK=1 once the host's owner has agreed"

out=../../docs/devq/data
mkdir -p "$out"
log=$out/410-spike-$(printf '%s' "$DIND_IMAGE" | tr ':/' '--')-$(date -u +%Y%m%dT%H%M%SZ).log
checks=$(/usr/bin/mktemp "/tmp/bf-lab-$LAB_ID.checks.XXXXXX")

main() {
  say "devq Swarm spike, lab $LAB_ID, $DIND_IMAGE"
  show dk version --format 'outer engine {{.Server.Version}} api {{.Server.APIVersion}}'
  # never tear down a lab this run did not start
  ! dk container inspect "$NODE_A" >/dev/null 2>&1 || die "a lab with id $LAB_ID is already up"
  [ "${DEVQ_LAB_KEEP:-}" = 1 ] || trap './down.sh' EXIT
  ./up.sh
  JOB_IMAGE=$(cat "$JOB_IMAGE_FILE")
  local fn want
  for fn in $(declare -F | awk '$3 ~ /^e[0-9][0-9]_/ { print $3 }'); do
    if [ $# -gt 0 ]; then
      for want in 00 10 "$@"; do case $fn in e${want}_*) break ;; esac; want=; done   # 00 and 10 set the scene
      [ -n "$want" ] || continue
    fi
    say ""; say "==== $fn"
    "$fn" || check "$fn" FAIL "the experiment itself stopped early"
    reset_jobs
  done
  say ""; say "==== summary"
  cat "$checks"
}
main "$@" 2>&1 | tee "$log"
echo "transcript: tools/devq-lab/$log"
! grep -q ' FAIL ' "$checks"
