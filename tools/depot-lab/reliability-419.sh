#!/usr/bin/env bash
# #419, the Swarm half of the harness: brings the lab up, floods a constrained fleet, cuts the bus off,
# cancels while it is cut off, and tears the lab down. It uses the docker CLI only (no coordinator), so it
# checks the fleet depot stands on and the injectors the coordinator tests will use.
# Env: see lib.sh. Needs DEPOT_LAB_PRIVILEGED_OK=1. Exit status is non-zero on any FAIL or INCONC.
set -euo pipefail
cd "$(dirname "$0")"
. ./lib.sh
. ./experiments.sh
. ./faults.sh
[ "${DEPOT_LAB_PRIVILEGED_OK:-}" = 1 ] || die "this starts privileged containers; set DEPOT_LAB_PRIVILEGED_OK=1 once the host's owner has agreed"

PASSENGERS=20
checks=$(/usr/bin/mktemp "/tmp/bf-lab-$LAB_ID.checks.XXXXXX")

# 20 submissions at once, 1 CPU and 256 MiB each, on 2 + 4 CPUs with 1 + 2 GiB left schedulable. The
# clients run inside the manager bus: 20 at once from here means 20 ssh connections to the outer host,
# and its sshd drops some. The flags are the ones passenger() uses.
r10_flood() {
  local i names=()
  for i in $(seq 1 $PASSENGERS); do names[${#names[@]}]=c$i; done
  dk exec "$BUS_A" sh -c '
    for n; do
      docker service create --detach --quiet --name "$n" --label depot.managed=true --label depot.fleet=lab \
        --mode replicated-passenger --replicas 1 --restart-condition none --constraint node.labels.depot.enabled==true \
        --init --reserve-cpu 1 --limit-cpu 1 --reserve-memory 256M --limit-memory 256M \
        --container-label depot.passenger-lab=1 "$0" sleep 15 >/dev/null &
    done
    wait' "$PASSENGER_IMAGE" "${names[@]}" || say "the create batch exited non-zero"
  local made; made=$(na service ls --filter label=depot.managed=true -q | wc -l | tr -d ' ')
  [ "$made" = $PASSENGERS ] || { check AC1 INCONC "only $made/$PASSENGERS services were created, so there is no flood to judge"; return 0; }
  local end=$(( $(date +%s) + WAIT * 3 )) done_n=0 peak=0 over= unlimited= sampled= a b ac am an au bc bm bn bu
  while [ "$(date +%s)" -lt $end ]; do
    a=$(reserved_on na) && b=$(reserved_on nb) || { sleep 2; continue; }
    read -r ac am an au <<<"$a"; read -r bc bm bn bu <<<"$b"
    [ "$ac" -le 2000000000 ] && [ "$am" -le $GiB ] || over="$over A=$a"
    [ "$bc" -le 4000000000 ] && [ "$bm" -le $(( 2 * GiB )) ] || over="$over B=$b"
    [ $(( au + bu )) = 0 ] || unlimited=yes
    [ $(( an + bn )) -le $peak ] || peak=$(( an + bn ))
    # one look at real use while passengers are running: an observation about this host, not a benchmark
    [ -n "$sampled" ] || [ "$bn" = 0 ] || { show nb stats --no-stream --format '{{.Name}} cpu={{.CPUPerc}} mem={{.MemUsage}}'; sampled=1; }
    done_n=$(na service ps --format '{{.CurrentState}}' "${names[@]}" 2>/dev/null | grep -c '^Complete' || true)
    [ "$done_n" = $PASSENGERS ] && break
    sleep 2
  done
  say "completed $done_n/$PASSENGERS, most passenger containers seen at once: $peak"
  [ "$done_n" = $PASSENGERS ] && check AC1 PASS "all $PASSENGERS queued passengers completed" || check AC1 FAIL "only $done_n/$PASSENGERS completed"
  if [ "$peak" = 0 ]; then check AC1 INCONC "no passenger container was ever seen running"
  elif [ -n "$over$unlimited" ]; then check AC1 FAIL "past the declared seat reservations:$over ${unlimited:+(a container without a limit)}"
  else check AC1 PASS "no sample had a bus past its declared CPU or memory (peak $peak containers, 6 CPUs)"; fi
  local twice=
  for i in "${names[@]}"; do [ "$(tasks "$i" | wc -l | tr -d ' ')" = 1 ] || twice="$twice $i"; done
  [ -z "$twice" ] && check AC2 PASS "every passenger has exactly one task" || check AC2 FAIL "more or less than one task:$twice"
}

r20_partition() {
  unpinned_on_b cut 90 || return 0
  local t; t=$(task cut)
  show bus_partition
  if ! wait_until "$WAIT" bus_is "$BUS_B" down; then
    check AC3 INCONC "the manager never marked the cut off bus down"; show bus_heal; return 0
  fi
  describe cut
  check AC3 SEEN "cut off bus: bus down, its task reads $(state cut), containers still on it: '$(running_on nb cut)'"
  sleep 20
  [ "$(tasks cut | wc -l | tr -d ' ')" = 1 ] && [ -z "$(ran_on na cut)" ] \
    && check AC3 PASS "partition: no replacement started elsewhere" || check AC3 FAIL "partition: a second run appeared"
  show bus_heal
  wait_until "$WAIT" buses_ready || { check AC3 INCONC "the bus did not rejoin after healing"; return 0; }
  need_done cut || return 0
  [ "$(task cut)" = "$t" ] && [ "$(ran_on nb cut | wc -l | tr -d ' ')" = 1 ] \
    && check AC3 PASS "healed: same task, one container, ended $(state cut)" || check AC3 FAIL "healed: task or container changed"
}

# Cancel while the bus cannot be heard. "Removed" is not "stopped": the container is still going, so
# depot must keep saying cancel_requested until the task's record is gone.
r30_cancel_unheard() {
  unpinned_on_b held $LONG || return 0
  local t; t=$(task held)
  show bus_partition
  wait_until "$WAIT" bus_is "$BUS_B" down || { check AC3 INCONC "the manager never marked the cut off bus down"; show bus_heal; return 0; }
  show na service rm held
  sleep 15
  local record container
  record=$(na inspect --format '{{.Status.State}} desired={{.DesiredState}}' "$t" 2>&1 | tr '\n' ' ') || true
  container=$(running_on nb held)
  check AC3 SEEN "cancel while unheard: task record '$record', container still running: '${container:-none}'"
  [ -n "$container" ] && check AC3 PASS "an accepted service rm does not mean the passenger stopped" \
    || check AC3 INCONC "the container had already stopped, so this run shows nothing about unheard cancels"
  show bus_heal
  wait_until "$WAIT" buses_ready || { check AC3 INCONC "the bus did not rejoin after healing"; return 0; }
  wait_until "$WAIT" no_passenger_containers && check AC3 PASS "the removed passenger stops once the bus is heard again" \
    || check AC3 FAIL "the removed passenger is still running after healing"
}

main() {
  say "depot reliability (#419), lab $LAB_ID, $DIND_IMAGE"
  ! dk container inspect "$BUS_A" >/dev/null 2>&1 || die "a lab with id $LAB_ID is already up"
  trap './down.sh' EXIT
  ./up.sh
  PASSENGER_IMAGE=$(cat "$PASSENGER_IMAGE_FILE")
  CURRENT=setup
  guard a "$BUS_A" $GiB
  guard b "$BUS_B" $(( 2 * GiB ))
  need depot-guard-a running && need depot-guard-b running || return 1
  plant_foreign
  local fn
  for fn in r10_flood r20_partition r30_cancel_unheard; do
    say ""; say "==== $fn"
    CURRENT=${fn%%_*}
    lab_healthy || { check "$CURRENT" INCONC "lab unhealthy before $fn, stopping here"; break; }
    "$fn" || check "$CURRENT" INCONC "the experiment itself stopped early"
    reset_passengers
  done
  foreign_intact && check AC4 PASS "the foreign service survived all of it, cleanup included" || check AC4 FAIL "the foreign service is gone"
  say ""; say "==== summary"
  cat "$checks"
}
main
! grep -qE ' (FAIL|INCONC) ' "$checks"
