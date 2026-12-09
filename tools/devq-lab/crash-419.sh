#!/usr/bin/env bash
# #419 end to end on the lab: the real busfactory coordinator is SIGKILLed during staging, creation,
# running and collection, loses a worker and the manager, and takes twenty submissions at once. This side
# does the cutting (crash-419-inside.sh asks for it) and watches both nodes' container events, so "nothing
# ran twice" and "no node held too much" are judged by the nodes, not by devq.
# Builds busfactory first (not privileged); the lab itself is privileged, so it needs
# DEVQ_LAB_PRIVILEGED_OK=1. Env: see lib.sh.
set -euo pipefail
cd "$(dirname "$0")"
. ./lib.sh
. ./faults.sh
[ "${DEVQ_LAB_PRIVILEGED_OK:-}" = 1 ] || die "this starts privileged containers; set DEVQ_LAB_PRIVILEGED_OK=1 once the host's owner has agreed"
RUST_IMAGE=${DEVQ_LAB_RUST_IMAGE:-bf-gate:1.89}
BIN_VOLUME=bf-lab-$LAB_ID-bin
RUNNER=bf-lab-$LAB_ID-crash
mkdir -p ../../docs/devq/data
log=../../docs/devq/data/419-crash-$(date -u +%Y%m%dT%H%M%SZ).log
events=$(/usr/bin/mktemp -d "/tmp/bf-lab-$LAB_ID.events.XXXXXX")
watchers=()

cleanup() {
  local p
  for p in ${watchers[@]+"${watchers[@]}"}; do kill "$p" 2>/dev/null || true; done
  dk rm -f "$RUNNER" >/dev/null 2>&1 || true
  ./down.sh
  dk volume rm -f "$BIN_VOLUME" >/dev/null 2>&1 || true
}

watch_node() { # a|b container
  dk exec "$2" docker events --filter type=container --filter event=start --filter event=die \
    --format '{{.TimeNano}} {{.Action}} {{index .Actor.Attributes "com.docker.swarm.service.name"}}' >"$events/$1" 2>&1 &
  watchers[${#watchers[@]}]=$!
}

# judge <a|b> <most containers it can hold at once>
most_at_once() { sort -n "$events/$1" | awk '$3 ~ /^devq-local-/ { n += $2 == "start" ? 1 : -1; if (n > m) m = n } END { print m + 0 }'; }
judge() {
  local starts twice a b bad=0
  starts=$(cat "$events/a" "$events/b" | awk '$2 == "start" && $3 ~ /^devq-local-/ { print $3 }')
  twice=$(printf '%s\n' "$starts" | sort | uniq -d)
  say "containers started: $(printf '%s\n' "$starts" | grep -c .), most at once: a=$(most_at_once a) b=$(most_at_once b)"
  if [ -z "$starts" ]; then echo "OUTER FAILED no container events were seen"; return 1; fi
  if [ -n "$twice" ]; then echo "OUTER FAILED started more than once: $twice"; bad=1; fi
  a=$(most_at_once a); b=$(most_at_once b)
  if [ "$a" -gt 2 ] || [ "$b" -gt 4 ]; then echo "OUTER FAILED a node held more one CPU jobs than it has CPUs"; bad=1; fi
  # a retried attempt next to the one it replaced: did the old container stop first?
  cat "$events/a" "$events/b" | sort -n | awk '
    $3 ~ /-a1$/ && $2 == "die" { died[substr($3, 1, length($3) - 3)] = $1 }
    $3 ~ /-a2$/ && $2 == "start" { started[substr($3, 1, length($3) - 3)] = $1 }
    END { for (j in started) if (j in died) printf "OUTER SEEN attempt 2 started %.1f s after attempt 1 died (negative: both ran at once)\n", (started[j] - died[j]) / 1e9
          else print "OUTER SEEN attempt 2 started and attempt 1 never reported dying" }'
  if ! foreign_intact; then echo "OUTER FAILED the foreign service is gone"; bad=1; fi
  [ $bad = 0 ] && echo "OUTER PASSED every attempt started once, no node over its CPUs, the foreign service is there"
}

main() {
  say "build busfactory with $RUST_IMAGE"
  # the source goes in over stdin: no host mounts
  COPYFILE_DISABLE=1 tar -cf - -C ../.. --exclude=.git --exclude=target --exclude=node_modules --exclude=desktop . \
    | dk run --rm -i --name "bf-lab-$LAB_ID-build" --platform "$PLATFORM" --memory 6g --memory-swap 6g --cpus 4 \
        -v bf-cargo-registry:/usr/local/cargo/registry -v bf-cargo-git:/usr/local/cargo/git -v bf-sccache:/sccache \
        -v "${DEVQ_LAB_TARGET_VOLUME:-bf-t-i12}:/tmp/target" -v "$BIN_VOLUME:/out" -e CARGO_TARGET_DIR=/tmp/target "$RUST_IMAGE" \
        sh -c 'mkdir /tmp/src && cd /tmp/src && tar -xf - && cargo build -p busfactory --locked 2>&1 && cp /tmp/target/debug/busfactory /out/busfactory'

  trap cleanup EXIT
  ./up.sh
  local image; image=$(cat "$JOB_IMAGE_FILE")
  JOB_IMAGE=$image
  plant_foreign
  watch_node a "$NODE_A"
  watch_node b "$NODE_B"
  # coordinator and client in one unprivileged container next to the manager
  dk run --rm --name "$RUNNER" --platform "$PLATFORM" --network "container:$NODE_A" \
      --memory 1g --memory-swap 1g --cpus 1 -v "$BIN_VOLUME:/out:ro" \
      -e DOCKER_HOST=tcp://127.0.0.1:2375 -e JOB_IMAGE="$image" \
      "$RUST_IMAGE" timeout 2400 bash -c "$(cat ./crash-419-inside.sh)" </dev/null 2>&1 \
    | while IFS= read -r line; do
        printf '%s\n' "$line"
        case $line in
          DEVQ-PARTITION-B) say "cutting $NODE_B off"; worker_partition </dev/null ;;
          DEVQ-HEAL-B) say "reconnecting $NODE_B"; worker_heal </dev/null ;;
          DEVQ-PAUSE-A) say "pausing $NODE_A"; dk pause "$NODE_A" </dev/null >/dev/null ;;
          DEVQ-UNPAUSE-A) say "unpausing $NODE_A"; dk unpause "$NODE_A" </dev/null >/dev/null ;;
          DEVQ-STATS)
            # real use while the flood burns CPU: observations about this host, not a benchmark
            for n in "$NODE_A" "$NODE_B"; do
              say "use on $n:"
              dk exec "$n" docker stats --no-stream --format '  {{.Name}} cpu={{.CPUPerc}} mem={{.MemUsage}}' </dev/null || true
            done ;;
        esac
      done || say "the inside script did not finish cleanly"
  worker_heal >/dev/null 2>&1 || true
  dk unpause "$NODE_A" >/dev/null 2>&1 || true
  sleep 5
  judge
}
main 2>&1 | tee "$log"
echo "transcript: $log"
grep -q "^INSIDE PASSED" "$log" && grep -q "^OUTER PASSED" "$log"
