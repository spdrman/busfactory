#!/bin/sh
# E2E_RUNNER for a hosted runner: runs one shard's script in a plain docker container on this machine
# instead of going through the slot and host scripts. Arguments as e2e-shards.sh passes them:
#   <shard> <image> <tree dir> <script>
# The images the units name that are not on a registry (busfactory-desktop-linux, busfactory-desktop-driver)
# are built here from the tree when they are missing.
set -eu
shard=$1 image=$2 dir=$3 script=$4
case $image in
  busfactory-desktop-linux)
    docker image inspect "$image" >/dev/null 2>&1 || docker build -q -f "$dir/desktop/Dockerfile.linux" -t "$image" "$dir/desktop" >&2 ;;
  busfactory-desktop-driver)
    docker image inspect busfactory-desktop-linux >/dev/null 2>&1 || docker build -q -f "$dir/desktop/Dockerfile.linux" -t busfactory-desktop-linux "$dir/desktop" >&2
    docker image inspect "$image" >/dev/null 2>&1 || docker build -q -f "$dir/desktop/e2e/shell/Dockerfile" -t "$image" "$dir/desktop/e2e/shell" >&2 ;;
esac
echo "=== HOST github-$(hostname)"
vols=
for v in $E2E_CI_VOLUMES; do vols="$vols -v $v"; done
# shellcheck disable=SC2086
exec docker run --rm --platform linux/amd64 $vols -v "$dir:/work" -w /work "$image" sh -c "$(cat "$script")"
