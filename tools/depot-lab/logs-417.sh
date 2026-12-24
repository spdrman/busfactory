#!/usr/bin/env bash
# #417 on the lab: brings it up, builds the reference worker image, pushes it into the lab registry and
# runs lab_logs_417 (coordinator, Swarm backend and runner together) from inside the manager's network
# namespace. Tears the lab down again.
# Env: see lib.sh; DEPOT_LAB_GATE_IMAGE is the image the test itself is built and run in.
set -euo pipefail
cd "$(dirname "$0")"
# the 1 GiB tmpfs store lib.sh gives each node cannot hold the Rust worker image
export DEPOT_LAB_TMPFS=${DEPOT_LAB_TMPFS:-0}
. ./lib.sh
[ "${DEPOT_LAB_PRIVILEGED_OK:-}" = 1 ] || die "this starts privileged containers; set DEPOT_LAB_PRIVILEGED_OK=1 once the host's owner has agreed"
GATE_IMAGE=${DEPOT_LAB_GATE_IMAGE:-bf-gate:1.89}
IMAGE=bf-depot-rust:lab-$LAB_ID
root=../..

! dk container inspect "$NODE_A" >/dev/null 2>&1 || die "a lab with id $LAB_ID is already up"
cleanup() { ./down.sh; dk image rm "$IMAGE" >/dev/null 2>&1 || true; }
trap cleanup EXIT
./up.sh
# up.sh sizes the registry for a few megabytes of alpine. It went away while taking the Rust image's
# layers, which are hundreds.
dk update --memory 1g --memory-swap 1g "$REG" >/dev/null

say "building the worker image"
tar -cf - -C "$root" Cargo.toml Cargo.lock crates docker/depot-rust \
  | dk build --platform "$PLATFORM" -f docker/depot-rust/Dockerfile -t "$IMAGE" -
dk save "$IMAGE" | dk exec -i "$NODE_A" docker load >/dev/null
na tag "$IMAGE" "$REG_ADDR/depot-lab/rust:417"
if ! na push -q "$REG_ADDR/depot-lab/rust:417" >/dev/null; then
  # The registry runs with --rm, so if it died only the daemon's events still say how.
  show dk inspect --format 'registry {{json .State}} memory {{.HostConfig.Memory}}' "$REG"
  show dk logs --tail 20 "$REG"
  show dk events --since 20m --until 0s --filter "container=$REG" --filter event=oom --filter event=die
  die "the push to the lab registry failed"
fi
ref=$(na image inspect --format '{{range .RepoDigests}}{{println .}}{{end}}' "$REG_ADDR/depot-lab/rust:417" | tr -d '\r' | grep "^$REG_ADDR/" | head -1)
say "worker image $ref"

say "running lab_logs_417"
tar -cf - -C "$root" Cargo.toml Cargo.lock rust-toolchain.toml crates \
  | dk run --rm -i --platform "$PLATFORM" --network "container:$NODE_A" --memory 6g --memory-swap 6g --cpus 4 \
      -v bf-cargo-registry:/usr/local/cargo/registry -v bf-cargo-git:/usr/local/cargo/git -v bf-sccache:/sccache \
      -v ${DEPOT_LAB_TARGET_VOLUME:-bf-t-i8}:/tmp/target -e CARGO_TARGET_DIR=/tmp/target -e DEPOT_LAB_IMAGE="$ref" -e DEPOT_LAB_HOST_IP="$IP_A" \
      "$GATE_IMAGE" sh -c 'mkdir -p /work && cd /work && tar -xf - && cargo test --locked -p busfactory-depot --test lab_logs_417 -- --ignored --nocapture'
