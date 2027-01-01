#!/usr/bin/env bash
set -eu
set -o pipefail

usage="usage: tools/macos-client.sh OUT_DIR [VERSION] (VERSION or BUSFACTORY_RC, for example 0.4.4-rc3)"
out=${1:?$usage}
version=${2:-${BUSFACTORY_RC:-}}
threshold=15
interval=${BUSFACTORY_MAC_WATCH_SECONDS-60}
roots=${BUSFACTORY_MAC_WRITE_ROOTS-${HOME:-/nonexistent}/workspace/wip:/tmp:/private/tmp}
lock=${BUSFACTORY_MAC_LOCK-/tmp/busfactory-macos-client.lock}
pid=
building=
holding=

fail() {
  echo "macos-client: $2" >&2
  exit "$1"
}

free_percent() {
  if [ -n "${BUSFACTORY_MAC_FREE_PERCENT_FILE:-}" ]; then
    cat "$BUSFACTORY_MAC_FREE_PERCENT_FILE" 2>/dev/null
  else
    memory_pressure -Q | sed -n 's/.*free percentage: \([0-9]*\)%.*/\1/p'
  fi
}

enough_free() {
  case $1 in
    '' | *[!0-9]*) return 1 ;;
  esac
  [ "$1" -ge "$threshold" ]
}

under_roots() {
  case $1 in
    */.. | */../* | */. | */./*) return 1 ;;
    /*) ;;
    *) return 1 ;;
  esac
  rest=$roots
  while [ -n "$rest" ]; do
    root=${rest%%:*}
    case $rest in
      *:*) rest=${rest#*:} ;;
      *) rest= ;;
    esac
    root=${root%/}
    [ -n "$root" ] || continue
    case $1 in
      "$root"/*) return 0 ;;
    esac
  done
  return 1
}

stop_group() {
  [ -n "$pid" ] || return 0
  kill -TERM -- "-$pid" 2>/dev/null || true
  i=0
  while kill -0 -- "-$pid" 2>/dev/null && [ "$i" -lt 50 ]; do
    sleep 0.1
    i=$((i + 1))
  done
  kill -KILL -- "-$pid" 2>/dev/null || true
  wait "$pid" 2>/dev/null || true
}

cleanup() {
  status=$?
  trap - EXIT
  if [ -n "$building" ]; then
    building=
    stop_group
  fi
  if [ -n "$holding" ]; then
    holding=
    rm -f "$lock/pid"
    rmdir "$lock" 2>/dev/null || true
  fi
  exit "$status"
}

acquire_lock() {
  if ! mkdir "$lock" 2>/dev/null; then
    owner=$(cat "$lock/pid" 2>/dev/null || true)
    if [ -z "$owner" ]; then
      fail 6 "another build holds $lock and has not written its pid yet; if no build is running, remove that directory"
    fi
    if kill -0 "$owner" 2>/dev/null; then
      fail 6 "another build holds $lock (pid $owner); wait for it to finish"
    fi
    rm -f "$lock/pid"
    rmdir "$lock" 2>/dev/null || true
    mkdir "$lock" 2>/dev/null || fail 6 "another build holds $lock"
  fi
  echo $$ > "$lock/pid"
  holding=1
}

case $interval in
  '' | *[!0-9]*) fail 2 "BUSFACTORY_MAC_WATCH_SECONDS must be a whole number of seconds, not '$interval'" ;;
esac
[ "$interval" -ge 1 ] || fail 2 "BUSFACTORY_MAC_WATCH_SECONDS must be at least 1"
if ! command -v codesign >/dev/null 2>&1; then
  fail 2 "this builds on macOS only (codesign was not found)"
fi
case $out in
  /*) ;;
  *) out=$PWD/$out ;;
esac
cd "$(dirname "$0")/.."

if [ -z "$version" ]; then
  version=$(git describe --tags --exact-match --match 'v[0-9]*' HEAD 2>/dev/null || true)
  version=${version#v}
fi
if [ -z "$version" ]; then
  fail 2 "give the version to stamp as the second argument or BUSFACTORY_RC, for example 0.4.4-rc3, or run from a commit that carries a v<version> tag"
fi
if ! printf '%s\n' "$version" | grep -Eq '^[0-9]+\.[0-9]+\.[0-9]+(-[0-9A-Za-z.]+)?$'; then
  fail 2 "'$version' is not a version like 0.4.4 or 0.4.4-rc3"
fi

target=${CARGO_TARGET_DIR:-$out/target}
cargo_home=${CARGO_HOME:-$out/cargo-home}
if [ -n "${CARGO_HOME:-}" ] && ! under_roots "$CARGO_HOME"; then
  fail 2 "CARGO_HOME=$CARGO_HOME is not under one of $roots; unset it and the script uses $out/cargo-home"
fi
for path in "$out" "$target" "$cargo_home" "$lock"; do
  under_roots "$path" || fail 2 "$path is not under one of $roots; I write nowhere else"
done
export CARGO_TARGET_DIR=$target CARGO_HOME=$cargo_home

head=$(git rev-parse HEAD)
local_commit=$(git rev-parse -q --verify "refs/tags/v$version^{commit}" 2>/dev/null || true)
if [ -n "$local_commit" ] && [ "$local_commit" != "$head" ]; then
  fail 7 "v$version is already a tag on another commit; use the next release candidate"
fi
if remote=$(git -c http.lowSpeedLimit=1 -c http.lowSpeedTime=10 ls-remote --tags origin "refs/tags/v$version" "refs/tags/v$version^{}" 2>/dev/null); then
  remote_commit=$(printf '%s\n' "$remote" | awk '$2 ~ /\^\{\}$/ {peeled = $1; next} {plain = $1} END {if (peeled != "") print peeled; else print plain}')
  if [ -n "$remote_commit" ] && [ "$remote_commit" != "$head" ]; then
    fail 7 "v$version is already tagged on origin on another commit; use the next release candidate"
  fi
else
  echo "macos-client: origin was not checked for v$version (git ls-remote failed or stalled)" >&2
fi

trap cleanup EXIT
trap 'exit 130' INT
trap 'exit 143' TERM
trap 'exit 129' HUP
acquire_lock

if [ -n "${BUSFACTORY_MAC_FREE_PERCENT_FILE:-}" ]; then
  echo "macos-client: WARNING: free memory is read from $BUSFACTORY_MAC_FREE_PERCENT_FILE (a test hook), not from memory_pressure" >&2
fi
free=$(free_percent || true)
if ! enough_free "$free"; then
  fail 3 "free memory is '$free' percent and the build needs at least $threshold percent free; not building"
fi

commit=$(git rev-parse --short=12 HEAD)
[ -n "$commit" ] || fail 2 "git did not give a commit to stamp"
export BUSFACTORY_COMMIT=$commit BUSFACTORY_TAG=v$version

export TMPDIR=$out/tmp
mkdir -p "$TMPDIR"
started=$(date +%s)
lowest=$free
set -m
nice -n 10 cargo build --release --locked -j 2 -p busfactory &
pid=$!
building=1
ticks=0
while kill -0 "$pid" 2>/dev/null; do
  sleep 1
  ticks=$((ticks + 1))
  [ "$ticks" -ge "$interval" ] || continue
  ticks=0
  free=$(free_percent || true)
  if enough_free "$free"; then
    [ "$free" -ge "$lowest" ] || lowest=$free
    continue
  fi
  building=
  stop_group
  fail 4 "free memory fell to '$free' percent, under $threshold; I stopped the build I started and everything below it, retry with -j 1"
done
status=0
wait "$pid" || status=$?
building=
[ "$status" -eq 0 ] || exit "$status"
elapsed=$(( $(date +%s) - started ))

dir=$out/busfactory-macos-$version-$commit
mkdir -p "$dir"
install -m 755 "$target/release/busfactory" "$dir/.busfactory.new"
codesign --verify "$dir/.busfactory.new" 2>/dev/null || codesign --force --sign - "$dir/.busfactory.new"
codesign --verify "$dir/.busfactory.new" || { rm -f "$dir/.busfactory.new"; exit 5; }
mv -f "$dir/.busfactory.new" "$dir/busfactory"
(cd "$dir" && shasum -a 256 busfactory > busfactory.sha256)
built=$("$dir/busfactory" version)
echo "macos-client: built version $version, commit $commit, in ${elapsed}s, lowest free memory seen $lowest percent; $built; staged in $dir, install it yourself (docs/depot/DEPLOY.md has the steps), this script does not"
