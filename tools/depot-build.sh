#!/usr/bin/env bash
# Build a Linux busfactory (depot included) in a container and put the binary in the directory given
# as the first argument (default ./dist). Nothing but Docker is needed, and nothing is mounted: the
# source goes in over stdin and the binary comes back over stdout. DEPOT_BUILD_DOCKER_ARGS adds to
# `docker run` (e.g. "--platform linux/amd64 --memory 6g"), DEPOT_BUILD_IMAGE picks the image.
# BUSFACTORY_RC=<version> checks it with tools/check-version.sh and stamps it and the commit into the build (#1041).
set -euo pipefail
cd "$(dirname "$0")/.."
out=${1:-dist}
stamp=()
if [ -n "${BUSFACTORY_RC:-}" ]; then
  tools/check-version.sh "$BUSFACTORY_RC"
  stamp=(-e "BUSFACTORY_TAG=v$BUSFACTORY_RC" -e "BUSFACTORY_COMMIT=$(git rev-parse --short=12 HEAD)")
fi
mkdir -p "$out"
COPYFILE_DISABLE=1 tar -cf - --exclude=./.git --exclude=./target --exclude=./desktop --exclude=./dist --exclude=node_modules . \
  | docker run --rm -i ${stamp[@]+"${stamp[@]}"} ${DEPOT_BUILD_DOCKER_ARGS:-} "${DEPOT_BUILD_IMAGE:-rust:1.89-bookworm}" sh -c '
      set -e
      mkdir /src && cd /src && tar -xf -
      cargo build --release --locked -p busfactory --target-dir /src/target >&2
      tar -C /src/target/release -cf - busfactory' \
  | tar -xf - -C "$out"
echo "built $out/busfactory"
