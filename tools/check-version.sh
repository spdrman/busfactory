#!/usr/bin/env bash
set -eu
set -o pipefail

usage="usage: tools/check-version.sh VERSION | --next"
[ $# -ge 1 ] || { echo "check-version: $usage" >&2; exit 2; }
arg=$1
cd "$(dirname "$0")/.."
manifest=${BUSFACTORY_MANIFEST:-Cargo.toml}

fail() {
  echo "check-version: $2" >&2
  exit "$1"
}

manifest_version=$(sed -n '/^\[workspace\.package\]/,/^\[/s/^version *= *"\(.*\)".*/\1/p' "$manifest" | head -n 1)
[ -n "$manifest_version" ] || fail 2 "no [workspace.package] version in $manifest"

remote_tags() {
  GIT_TERMINAL_PROMPT=0 GIT_SSH_COMMAND=${GIT_SSH_COMMAND:-"ssh -o BatchMode=yes -o ConnectTimeout=10"} git -c http.lowSpeedLimit=1 -c http.lowSpeedTime=10 ls-remote --tags origin "$@" 2>/dev/null
}

if [ "$arg" = "--next" ]; then
  base=${manifest_version%%-*}
  local_tags=$(git tag --list "v$base" "v$base-rc*" 2>/dev/null || true)
  remote_names=
  if remote=$(remote_tags "refs/tags/v$base" "refs/tags/v$base-rc*"); then
    remote_names=$(printf '%s\n' "$remote" | awk '{print $2}' | sed 's|^refs/tags/||; s|\^{}$||')
  else
    echo "check-version: origin was not checked for tags of $base (git ls-remote failed or stalled)" >&2
  fi
  if printf '%s\n%s\n' "$local_tags" "$remote_names" | grep -qx "v$base"; then
    fail 9 "v$base is already tagged, so $base is released; bump the manifest to the next version before asking for a release candidate"
  fi
  highest=$(printf '%s\n%s\n' "$local_tags" "$remote_names" | sed -n "s/^v$base-rc\([0-9][0-9]*\)$/\1/p" | sort -n | tail -n 1)
  echo "$base-rc$(( 10#${highest:-0} + 1 ))"
  exit 0
fi

version=$arg
if ! printf '%s\n' "$version" | grep -Eq '^[0-9]+\.[0-9]+\.[0-9]+(-[0-9A-Za-z.]+)?$'; then
  fail 2 "'$version' is not a version like 0.4.4 or 0.4.4-rc3"
fi

if [ "$version" != "$manifest_version" ]; then
  fail 8 "$manifest says $manifest_version but this build is stamped $version; commit the bump to $version first so the manifest, the client and the coordinator agree"
fi

head=$(git rev-parse HEAD)
local_commit=$(git rev-parse -q --verify "refs/tags/v$version^{commit}" 2>/dev/null || true)
if [ -n "$local_commit" ] && [ "$local_commit" != "$head" ]; then
  fail 7 "v$version is already a tag on another commit; use the next release candidate (tools/check-version.sh --next)"
fi
if remote=$(remote_tags "refs/tags/v$version" "refs/tags/v$version^{}"); then
  remote_commit=$(printf '%s\n' "$remote" | awk '$2 ~ /\^\{\}$/ {peeled = $1; next} {plain = $1} END {if (peeled != "") print peeled; else print plain}')
  if [ -n "$remote_commit" ] && [ "$remote_commit" != "$head" ]; then
    fail 7 "v$version is already tagged on origin on another commit; use the next release candidate (tools/check-version.sh --next)"
  fi
else
  echo "check-version: origin was not checked for v$version (git ls-remote failed or stalled)" >&2
fi
