#!/usr/bin/env bash
# The #414 demo on a real Swarm: two clients queue passengers on the two bus lab, they run as capacity
# frees, a wait is interrupted, a passenger is cancelled and the coordinator is restarted in the middle.
# Builds busfactory first (not privileged); the lab itself is privileged, so it needs
# DEPOT_LAB_PRIVILEGED_OK=1. Env: see lib.sh.
set -euo pipefail
cd "$(dirname "$0")"
. ./lib.sh
[ "${DEPOT_LAB_PRIVILEGED_OK:-}" = 1 ] || die "this starts privileged containers; set DEPOT_LAB_PRIVILEGED_OK=1 once the host's owner has agreed"
RUST_IMAGE=${DEPOT_LAB_RUST_IMAGE:-bf-gate:1.89}
BIN_VOLUME=bf-lab-$LAB_ID-bin
RUNNER=bf-lab-$LAB_ID-demo
mkdir -p ../../docs/depot/data
log=../../docs/depot/data/414-demo-$(date -u +%Y%m%dT%H%M%SZ).log

cleanup() {
  dk rm -f "$RUNNER" >/dev/null 2>&1 || true
  ./down.sh
  dk volume rm -f "$BIN_VOLUME" >/dev/null 2>&1 || true
}

main() {
  say "build busfactory with $RUST_IMAGE"
  # the source goes in over stdin: no host mounts
  COPYFILE_DISABLE=1 tar -cf - -C ../.. --exclude=.git --exclude=target --exclude=node_modules --exclude=desktop . \
    | dk run --rm -i --name "bf-lab-$LAB_ID-build" --platform "$PLATFORM" --memory 6g --memory-swap 6g --cpus 4 \
        -v bf-cargo-registry:/usr/local/cargo/registry -v bf-cargo-git:/usr/local/cargo/git -v bf-sccache:/sccache \
        -v "${DEPOT_LAB_TARGET_VOLUME:-bf-t-i5}:/tmp/target" -v "$BIN_VOLUME:/out" -e CARGO_TARGET_DIR=/tmp/target "$RUST_IMAGE" \
        sh -c 'mkdir /tmp/src && cd /tmp/src && tar -xf - && cargo build -p busfactory --locked 2>&1 && cp /tmp/target/debug/busfactory /out/busfactory'

  [ "${DEPOT_LAB_KEEP:-}" = 1 ] || trap cleanup EXIT
  ./up.sh
  local image; image=$(cat "$PASSENGER_IMAGE_FILE")
  # coordinator and both clients in one unprivileged container next to the manager
  dk run --rm --name "$RUNNER" --platform "$PLATFORM" --network "container:$BUS_A" \
      --memory 1g --memory-swap 1g --cpus 1 -v "$BIN_VOLUME:/out:ro" \
      -e DOCKER_HOST=tcp://127.0.0.1:2375 -e PASSENGER_IMAGE="$image" \
      "$RUST_IMAGE" timeout 900 bash -c "$(cat ./demo-414-inside.sh)" </dev/null
}
main 2>&1 | tee "$log"
echo "transcript: $log"
grep -q "^DEMO PASSED" "$log"
