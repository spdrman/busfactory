#!/bin/sh
set -eu
dry=0
push=0
while [ $# -gt 0 ]; do
  case "$1" in
    --dry-run) dry=1; shift ;;
    --push) push=1; shift ;;
    *) break ;;
  esac
done
if [ $# -ne 2 ]; then
  echo "usage: tools/depot-guard-image.sh [--dry-run] [--push] <amd64|arm64> <registry>" >&2
  exit 64
fi
arch=$1
registry=$2
case "$arch" in
  amd64|arm64) ;;
  *) echo "depot-guard-image: $arch is not an architecture depot builds for: amd64 or arm64" >&2; exit 64 ;;
esac
case "$registry" in
  ""|*[!A-Za-z0-9._:/-]*) echo "depot-guard-image: $registry is not a plain registry name" >&2; exit 64 ;;
esac
cd "$(dirname "$0")/.."
tag="$registry/depot-guard:$arch"
run() {
  echo "+ $*"
  if [ "$dry" = 0 ]; then "$@"; fi
}
run docker build --platform "linux/$arch" -f docker/depot-guard/Dockerfile -t "$tag" .
if [ "$push" = 1 ]; then
  run docker push "$tag"
  run docker image inspect --format '{{index .RepoDigests 0}}' "$tag"
  echo "put that digest under [guard_images] $arch in setup.toml, then run busfactory depot guard update <node> on the manager"
fi
