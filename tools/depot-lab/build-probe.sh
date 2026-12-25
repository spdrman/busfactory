#!/usr/bin/env bash
# Build the bollard probe on the workspace toolchain inside a container on the lab's daemon, into the named
# volume the spike runs it from. Not privileged. The source goes in over stdin, no host mounts. The
# resolved Cargo.lock comes back on stdout and is kept next to the manifest.
set -euo pipefail
cd "$(dirname "$0")"
. ./lib.sh
RUST_IMAGE=${DEPOT_LAB_RUST_IMAGE:-rust:1.89-bookworm}
lock=$(/usr/bin/mktemp /tmp/bf-lab-probe.lock.XXXXXX)
tar -cf - -C bollard-probe Cargo.toml src $([ ! -f bollard-probe/Cargo.lock ] || echo Cargo.lock) \
  | dk run --rm -i --name bf-lab-probe-build --platform "$PLATFORM" --memory 6g --memory-swap 6g --cpus 4 \
      -v "$PROBE_VOLUME:/probe" -e CARGO_TARGET_DIR=/probe/target "$RUST_IMAGE" \
      sh -c 'mkdir -p /probe/src && cd /probe/src && tar -xf - && rustc --version >&2 && if [ -f Cargo.lock ]; then cargo build --locked >&2; else cargo build >&2; fi && cat Cargo.lock' >"$lock"
cp "$lock" bollard-probe/Cargo.lock
