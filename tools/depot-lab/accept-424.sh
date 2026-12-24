#!/usr/bin/env bash
# #424 final acceptance on the lab: brings the two node lab up, builds busfactory and the reference
# worker image from this tree, and runs accept-424-inside.sh next to the manager (five clients over
# CLI, MCP and the screen, runners included). This side then checks from the nodes that nothing is
# left behind and a service depot did not make survived.
# The lab is privileged, so it needs DEPOT_LAB_PRIVILEGED_OK=1. Env: see lib.sh.
set -euo pipefail
cd "$(dirname "$0")"
# the 1 GiB tmpfs store lib.sh gives each node cannot hold the Rust worker image
export DEPOT_LAB_TMPFS=${DEPOT_LAB_TMPFS:-0}
. ./lib.sh
. ./faults.sh
[ "${DEPOT_LAB_PRIVILEGED_OK:-}" = 1 ] || die "this starts privileged containers; set DEPOT_LAB_PRIVILEGED_OK=1 once the host's owner has agreed"
GATE_IMAGE=${DEPOT_LAB_GATE_IMAGE:-bf-gate:1.89}
IMAGE=bf-depot-rust:lab-$LAB_ID
BIN_VOLUME=bf-lab-$LAB_ID-bin
RUNNER=bf-lab-$LAB_ID-accept
root=../..
mkdir -p $root/docs/depot/data
log=$root/docs/depot/data/424-accept-$(date -u +%Y%m%dT%H%M%SZ).log

! dk container inspect "$NODE_A" >/dev/null 2>&1 || die "a lab with id $LAB_ID is already up"
cleanup() {
  dk rm -f "$RUNNER" >/dev/null 2>&1 || true
  ./down.sh
  dk volume rm -f "$BIN_VOLUME" >/dev/null 2>&1 || true
  dk image rm "$IMAGE" >/dev/null 2>&1 || true
}

main() {
  say "build busfactory with $GATE_IMAGE"
  # the source goes in over stdin: no host mounts
  COPYFILE_DISABLE=1 tar -cf - -C $root --exclude=.git --exclude=target --exclude=node_modules --exclude=desktop . \
    | dk run --rm -i --name "bf-lab-$LAB_ID-build" --platform "$PLATFORM" --memory 6g --memory-swap 6g --cpus 4 \
        -v bf-cargo-registry:/usr/local/cargo/registry -v bf-cargo-git:/usr/local/cargo/git -v bf-sccache:/sccache \
        -v "${DEPOT_LAB_TARGET_VOLUME:-bf-t-i14}:/tmp/target" -v "$BIN_VOLUME:/out" -e CARGO_TARGET_DIR=/tmp/target "$GATE_IMAGE" \
        sh -c 'mkdir /tmp/src && cd /tmp/src && tar -xf - && cargo build -p busfactory --locked 2>&1 && cp /tmp/target/debug/busfactory /out/busfactory'

  trap cleanup EXIT
  ./up.sh
  # up.sh sizes the registry for a few megabytes of alpine; the Rust image is hundreds.
  dk update --memory 1g --memory-swap 1g "$REG" >/dev/null
  say "building the worker image"
  tar -cf - -C $root Cargo.toml Cargo.lock crates docker/depot-rust \
    | dk build --platform "$PLATFORM" -f docker/depot-rust/Dockerfile -t "$IMAGE" -
  dk save "$IMAGE" | dk exec -i "$NODE_A" docker load >/dev/null
  na tag "$IMAGE" "$REG_ADDR/depot-lab/rust:424"
  na push -q "$REG_ADDR/depot-lab/rust:424" >/dev/null
  local ref
  ref=$(na image inspect --format '{{range .RepoDigests}}{{println .}}{{end}}' "$REG_ADDR/depot-lab/rust:424" | tr -d '\r' | grep "^$REG_ADDR/" | head -1)
  say "worker image $ref"
  # Each node unpacks the image and starts it once before anything is timed: a first pull of the
  # Rust image can take minutes here, and the checks inside are about the queue, not the registry.
  na run --rm --entrypoint true "$ref"
  nb pull -q "$ref" >/dev/null
  nb run --rm --entrypoint true "$ref"
  say "the image is on both nodes"
  say "engines: $(na version --format '{{.Server.Version}}' | tr -d '\r') and $(nb version --format '{{.Server.Version}}' | tr -d '\r')"

  JOB_IMAGE=$(cat "$JOB_IMAGE_FILE")
  plant_foreign
  # coordinator and every client in one unprivileged container next to the manager
  dk run --rm --name "$RUNNER" --platform "$PLATFORM" --network "container:$NODE_A" \
      --memory 1g --memory-swap 1g --cpus 1 -v "$BIN_VOLUME:/out:ro" \
      -e DOCKER_HOST=tcp://127.0.0.1:2375 -e JOB_IMAGE="$ref" -e HOST_IP="$IP_A" \
      "$GATE_IMAGE" timeout 2400 bash -c "$(cat ./accept-424-inside.sh)" </dev/null 2>&1

  local left
  left=$(na service ls --format '{{.Name}}' | tr -d '\r' | grep -c '^depot-local-' || true)
  [ "$left" = 0 ] || { echo "OUTER FAILED $left depot services left behind"; return 1; }
  left=$(na secret ls --format '{{.Name}}' | tr -d '\r' | grep -c '^depot-' || true)
  [ "$left" = 0 ] || { echo "OUTER FAILED $left depot secrets left behind"; return 1; }
  foreign_intact || { echo "OUTER FAILED the foreign service is gone"; return 1; }
  echo "OUTER PASSED no depot service or secret left, the foreign service is there"
}
main 2>&1 | tee "$log"
echo "transcript: $log"
grep -q "^INSIDE PASSED" "$log" && grep -q "^OUTER PASSED" "$log"
