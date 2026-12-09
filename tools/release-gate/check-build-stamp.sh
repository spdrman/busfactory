#!/usr/bin/env bash
# The version stamp of a build at a release commit says the version tag, not `latest`.
# finalize moves the lightweight tag `latest` onto the commit the version tag (v0.3.0) is on, and
# `git describe --tags --exact-match` picks `latest` when both are there. This builds crates/busfactory/build.rs
# as it is, runs it in a scratch repo with both tags on one commit and checks the tag it stamps.
#
#   tools/release-gate/check-build-stamp.sh      (needs rustc and git; run by the lint job of release-verify.yml)
set -euo pipefail
root=$(git rev-parse --show-toplevel)
dir=$(mktemp -d /tmp/busfactory-stamp.XXXXXX)
trap 'rm -rf "$dir"' EXIT

rustc --edition 2021 -o "$dir/build-script" "$root/crates/busfactory/build.rs"
git init -q "$dir/repo"
cd "$dir/repo"
git -c user.name=t -c user.email=t@example.com commit -q --allow-empty -m stamp
git tag v0.3.0
git tag latest
out=$(env -u BUSFACTORY_TAG -u BUSFACTORY_COMMIT "$dir/build-script")
echo "$out"
case $out in
  *"BUSFACTORY_BUILD_TAG=v0.3.0"*) echo "the stamp says v0.3.0" ;;
  *) echo "the stamp does not say v0.3.0 although v0.3.0 and latest are on the same commit" >&2; exit 1 ;;
esac
