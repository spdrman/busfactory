#!/usr/bin/env bash
set -euo pipefail
cd "$(dirname "$0")/.."
out=${1:-dist}
stamp=()
if [ -n "${BUSFACTORY_RC:-}" ]; then
  tools/check-version.sh "$BUSFACTORY_RC"
  if [ -n "$(git status --porcelain)" ]; then
    echo "depot-build: refuses a tree with uncommitted changes, because the build stamps HEAD but packs the tree; commit or clean it first" >&2
    exit 10
  fi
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
