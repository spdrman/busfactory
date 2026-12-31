#!/usr/bin/env bash
# The #413 backend tests against a real Swarm: build the test binary (not privileged), bring the lab
# up, run the binary next to the manager, take the lab down. Env: see lib.sh. Starts privileged
# containers, so it needs DEPOT_LAB_PRIVILEGED_OK=1.
set -euo pipefail
cd "$(dirname "$0")"
. ./lib.sh
[ "${DEPOT_LAB_PRIVILEGED_OK:-}" = 1 ] || die "this starts privileged containers; set DEPOT_LAB_PRIVILEGED_OK=1 once the host's owner has agreed"
RUST_IMAGE=${DEPOT_LAB_RUST_IMAGE:-bf-gate:1.89}
TEST=${DEPOT_LAB_TEST:-swarm_lab_413}
BIN_VOLUME=bf-lab-$LAB_ID-bin
RUNNER=bf-lab-$LAB_ID-test
mkdir -p ../../docs/depot/data
log=../../docs/depot/data/413-lab-$(date -u +%Y%m%dT%H%M%SZ).log

cleanup() {
  dk rm -f "$RUNNER" >/dev/null 2>&1 || true
  ./down.sh
  dk volume rm -f "$BIN_VOLUME" >/dev/null 2>&1 || true
}

main() {
  say "build swarm_lab_413 with $RUST_IMAGE"
  # the source goes in over stdin: no host mounts
  COPYFILE_DISABLE=1 tar -cf - -C ../.. --exclude=.git --exclude=target --exclude=node_modules --exclude=desktop . \
    | dk run --rm -i --name "bf-lab-$LAB_ID-build" --platform "$PLATFORM" --memory 6g --memory-swap 6g --cpus 4 \
        -v bf-cargo-registry:/usr/local/cargo/registry -v bf-cargo-git:/usr/local/cargo/git -v bf-sccache:/sccache \
        -v "${DEPOT_LAB_TARGET_VOLUME:-bf-t-i4}:/tmp/target" -v "$BIN_VOLUME:/out" -e CARGO_TARGET_DIR=/tmp/target -e TEST="$TEST" "$RUST_IMAGE" \
        sh -c 'mkdir /tmp/src && cd /tmp/src && tar -xf - && cargo test -p busfactory-depot --locked --test $TEST --no-run 2>&1 \
               && cp "$(ls -t /tmp/target/debug/deps/$TEST-* | grep -v "\\.d$" | head -1)" /out/$TEST'

  [ "${DEPOT_LAB_KEEP:-}" = 1 ] || trap cleanup EXIT
  ./up.sh
  local image; image=$(cat "$PASSENGER_IMAGE_FILE")
  dk run --rm --name "$RUNNER" --platform "$PLATFORM" --network "container:$BUS_A" \
      --memory 256m --memory-swap 256m --cpus 0.5 -v "$BIN_VOLUME:/out:ro" \
      -e DOCKER_HOST=tcp://127.0.0.1:2375 -e DEPOT_LAB_IMAGE="$image" -e DEPOT_LAB_PAUSE_B=1 -e DEPOT_LAB_ENGINES="$BUS_A=tcp://$IP_A:2375,$BUS_B=tcp://$IP_B:2375" \
      "$RUST_IMAGE" timeout 1500 /out/$TEST --ignored --test-threads=1 --nocapture ${DEPOT_LAB_FILTER:-} 2>&1 \
    | while IFS= read -r line; do
        printf '%s\n' "$line"
        case $line in
          *DEPOT-PAUSE-B*) say "pausing $BUS_B"; dk pause "$BUS_B" >/dev/null ;;
          *DEPOT-UNPAUSE-B*) say "unpausing $BUS_B"; dk unpause "$BUS_B" >/dev/null ;;
        esac
      done
}
main 2>&1 | tee "$log"
echo "transcript: $log"
grep -q "^test result: ok" "$log"
