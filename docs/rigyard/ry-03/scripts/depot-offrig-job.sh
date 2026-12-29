#!/usr/bin/env bash
set -u
set -o pipefail
export RUSTUP_TOOLCHAIN=1.99.1
pin=37fc3e412b4085fe1c1d673aaec9d5f329b06637
tag=v0.11.3
repo=https://github.com/spiritledsoftware/offrig
root=$(cd "$(dirname "$0")/.." && pwd)
work=$(mktemp -d /tmp/ry03-offrig-job.XXXXXX)
tdir=${CARGO_TARGET_DIR:-$work/src/target}
cd "$work" || exit 2

stage() {
  name=$1
  shift
  printf 'STAGE %s begin\n' "$name"
  "$@"
  rc=$?
  printf 'STAGE %s rc=%s\n' "$name" "$rc"
  return 0
}

pin_checkout() {
  git clone --quiet "$repo.git" src || return 1
  git -C src checkout --quiet --detach "$pin" || return 1
  head=$(git -C src rev-parse HEAD)
  tagged=$(git -C src rev-list -n 1 "refs/tags/$tag")
  printf 'head=%s\ntag_%s=%s\n' "$head" "$tag" "$tagged"
  [ "$head" = "$pin" ] && [ "$tagged" = "$pin" ]
}

release_checksums() {
  mkdir -p rel
  for target in x86_64-unknown-linux-musl aarch64-unknown-linux-musl aarch64-apple-darwin x86_64-apple-darwin; do
    archive=offrig-$tag-$target.tar.gz
    curl -fsSL --retry 3 -o "rel/$archive" "$repo/releases/download/$tag/$archive" || return 1
    curl -fsSL --retry 3 -o "rel/$archive.sha256" "$repo/releases/download/$tag/$archive.sha256" || return 1
    want=$(awk '{print $1}' "rel/$archive.sha256" | head -n1)
    got=$(sha256sum "rel/$archive" | cut -d' ' -f1)
    printf '%s published=%s computed=%s match=%s\n' "$target" "$want" "$got" "$([ "$want" = "$got" ] && echo yes || echo NO)"
    [ "$want" = "$got" ] || return 1
  done
  curl -fsSL --retry 3 -o rel/SHA256SUMS "$repo/releases/download/$tag/SHA256SUMS" || return 1
  (cd rel && grep -E 'offrig-' SHA256SUMS | sha256sum -c -)
}

release_contents() {
  archive=offrig-$tag-x86_64-unknown-linux-musl.tar.gz
  mkdir -p rel/x
  tar -xzf "rel/$archive" -C rel/x || return 1
  find rel/x -type f | sort
  (cd rel/x/offrig-$tag-x86_64-unknown-linux-musl/libexec && cat offrigd.sha256 && sha256sum offrigd-linux-x86_64 offrigd-linux-aarch64)
  printf 'release client posthog host strings: %s\n' "$(grep -c -a 'us.i.posthog.com' rel/x/offrig-$tag-x86_64-unknown-linux-musl/bin/offrig)"
}

build() {
  env -u OFFRIG_POSTHOG_API_KEY -u OFFRIG_POSTHOG_HOST -u OFFRIG_SENTRY_DSN \
    cargo build --release --locked --manifest-path src/Cargo.toml -p offrig -p offrigd || return 1
  sha256sum $tdir/release/offrig $tdir/release/offrigd
  printf 'source client posthog host strings: %s\n' "$(grep -c -a 'us.i.posthog.com' $tdir/release/offrig)"
  printf 'source client sentry ingest strings: %s\n' "$(grep -c -a 'ingest.*sentry' $tdir/release/offrig)"
}

quiet_env() {
  export HOME="$work/home" XDG_CONFIG_HOME="$work/home/.config" XDG_STATE_HOME="$work/home/.state" XDG_CACHE_HOME="$work/home/.cache"
  export OFFRIG_NO_TELEMETRY=1 DO_NOT_TRACK=1 OFFRIG_NO_UPDATE_NOTIFIER=1
  mkdir -p "$HOME"
}

probe_client() {
  quiet_env
  bin=$tdir/release/offrig
  "$bin" --version
  "$bin" telemetry status
  env -u OFFRIG_NO_TELEMETRY -u DO_NOT_TRACK "$bin" telemetry status
}

probe_no_fallback() (
  quiet_env
  bin=$tdir/release/offrig
  mkdir -p "$work/proj"
  cd "$work/proj" || return 1
  git init -q . && git config user.email a@b.invalid && git config user.name ry03 && printf 'x\n' > f && git add f && git commit -q -m init
  marker=/tmp/ry03-local-marker-$$
  rm -f "$marker"
  "$bin" run --rig ry03-does-not-exist --json=stream --report-file "$work/unknown.json" --no-daemon -- sh -c "touch $marker" > "$work/unknown.ndjson" 2> "$work/unknown.err"
  printf 'unknown-rig exit=%s marker_present=%s\n' "$?" "$([ -e "$marker" ] && echo yes || echo no)"
  cat "$work/unknown.ndjson"
  mkdir -p "$HOME/.config/offrig"
  printf '[rigs.ry03-docker-gone]\nprovider = "local"\n' > "$HOME/.config/offrig/config.toml"
  DOCKER_HOST=unix:///nonexistent/ry03.sock "$bin" run --rig ry03-docker-gone --json=stream --report-file "$work/gone.json" --no-daemon -- sh -c "touch $marker" > "$work/gone.ndjson" 2> "$work/gone.err"
  printf 'docker-unreachable exit=%s marker_present=%s\n' "$?" "$([ -e "$marker" ] && echo yes || echo no)"
  cat "$work/gone.ndjson"
  cat "$work/gone.json"
  here=$root
  python3 -I "$here/scripts/classify.py" --exit 125 "$work/unknown.ndjson"
  python3 -I "$here/scripts/classify.py" --exit 125 "$work/gone.ndjson"
  ps -eo pid,args | grep -c "[t]ouch $marker" || true
)

capability_probe() {
  printf 'uid=%s\n' "$(id -u)"
  ls -l /var/run/docker.sock /run/podman/podman.sock 2>&1 | head -2
  command -v docker podman unshare 2>&1 | head -3
  unshare -U true 2>&1 && echo "user namespace: allowed" || echo "user namespace: refused"
  touch /sys/fs/cgroup/ry03-probe 2>&1 && echo "cgroup tree: writable" || echo "cgroup tree: read-only or refused"
  command -v ssh sshd 2>&1 | head -2
}

loopback_real_worker() (
  quiet_env
  bin=$tdir/release/offrig
  worker=$tdir/release/offrigd
  mkdir -p "$work/fx" && cp -R "$root/fixture/." "$work/fx/"
  cd "$work/fx" || return 1
  printf 'client host: %s\n' "$(cat /proc/sys/kernel/hostname)"
  "$bin" _loopback --worker "$worker" -- sh -c 'echo worker-out; echo worker-err >&2; hostname; exit 7'
  printf 'loopback exit=%s\n' "$?"
  "$bin" _loopback --worker "$worker" -- false
  printf 'loopback false exit=%s\n' "$?"
  "$bin" _loopback --worker "$worker" -- cargo test -q -- pass_
  printf 'loopback cargo pass exit=%s\n' "$?"
  "$bin" _loopback --worker "$worker" -- cargo test -q -- fail_one
  printf 'loopback cargo fail exit=%s\n' "$?"
  "$bin" _loopback --worker "$worker" -- cargo test -q -- pass_identity --nocapture
  printf 'loopback identity exit=%s\n' "$?"
)

upstream_unit() {
  cargo test --locked --manifest-path "$work/src/Cargo.toml" -p offrig --lib -- \
    product_telemetry error:: telemetry:: sync::writeback provider::ssh loopback shim::tests::fallback_eligibility runner::tests 2>&1 | grep -E 'test result|running|FAILED|failed|panicked|^error' | head -n 40
  cargo test --locked --manifest-path "$work/src/Cargo.toml" -p offrig-protocol 2>&1 | grep -E 'test result|FAILED|failed|^error' | head -n 20
}

upstream_integration() {
  cargo test --locked --manifest-path "$work/src/Cargo.toml" -p offrig --test integration -- \
    fake_e2e sync_m3 daemon_writeback_m3 loopback 2>&1 | grep -E 'test |test result|running|FAILED|failed|panicked|^error' | head -n 60
}

upstream_failure_detail() {
  for attempt in 1 2; do
    printf 'attempt %s\n' "$attempt"
    cargo test --locked --manifest-path "$work/src/Cargo.toml" -p offrig --test integration -- \
      writeback_mutations_nonzero_exit --nocapture 2>&1 | grep -E -A8 'panicked|test result' | head -n 30
  done
  printf 'umask=%s tmp_fs=%s\n' "$(umask)" "$(stat -f -c %T /tmp)"
}

upstream_failure_variants() {
  mkdir -p /dev/shm/ry03-tmp
  printf 'TMPDIR=/dev/shm/ry03-tmp fs=%s\n' "$(stat -f -c %T /dev/shm/ry03-tmp)"
  TMPDIR=/dev/shm/ry03-tmp cargo test --locked --manifest-path "$work/src/Cargo.toml" -p offrig --test integration -- \
    writeback_mutations_nonzero_exit --nocapture 2>&1 | grep -E 'test result|left:|right:|panicked' | head -n 10
}

stage pin pin_checkout
stage release_checksums release_checksums
stage release_contents release_contents
stage build build
stage probe_client probe_client
stage probe_no_fallback probe_no_fallback
stage capability_probe capability_probe
stage loopback_real_worker loopback_real_worker
stage upstream_unit upstream_unit
stage upstream_integration upstream_integration
stage upstream_failure_detail upstream_failure_detail
stage upstream_failure_variants upstream_failure_variants
