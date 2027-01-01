#!/usr/bin/env bash
set -u
set -o pipefail
export RUSTUP_TOOLCHAIN=1.99.1
export OFFRIG_NO_TELEMETRY=1 DO_NOT_TRACK=1 OFFRIG_NO_UPDATE_NOTIFIER=1
pin=37fc3e412b4085fe1c1d673aaec9d5f329b06637
repo=https://github.com/spiritledsoftware/offrig
root=$(cd "$(dirname "$0")/.." && pwd)
work=$(mktemp -d /tmp/ry03-rung2.XXXXXX)
cd "$work" || exit 2

stage() {
  name=$1
  shift
  printf 'STAGE %s begin\n' "$name"
  "$@"
  printf 'STAGE %s rc=%s\n' "$name" "$?"
  return 0
}

pin_checkout() {
  git clone --quiet "$repo.git" src || return 1
  git -C src checkout --quiet --detach "$pin" || return 1
  [ "$(git -C src rev-parse HEAD)" = "$pin" ] && printf 'head=%s\n' "$pin"
  cp "$root/rung2/ry03_rung2.rs" src/crates/offrig/tests/integration/ry03_rung2.rs || return 1
  printf 'mod ry03_rung2;\n' >> src/crates/offrig/tests/integration/main.rs
  git -C src status --short
}

filesystems() {
  printf 'tmp=%s shm=%s\n' "$(stat -f -c %T /tmp)" "$(stat -f -c %T /dev/shm)"
  uname -r
  git --version
}

compile() {
  env -u OFFRIG_POSTHOG_API_KEY -u OFFRIG_POSTHOG_HOST -u OFFRIG_SENTRY_DSN \
    cargo test --locked --manifest-path src/Cargo.toml -p offrig --test integration --no-run 2>&1 | grep -E '^(error|warning: unused)|Executable|-->|aborting' | head -n 60
}

mine() {
  RY03_BASE=$1 cargo test --locked --manifest-path src/Cargo.toml -p offrig --test integration -- "$2" --nocapture --test-threads=1 2>&1 \
    | grep -E 'RY03R2\||^test |test result|panicked|left:|right:|assertion|^error' | cut -c1-900 | head -n 200
}

upstream_writeback_repeat() {
  for i in 1 2 3 4 5 6 7 8 9 10; do
    cargo test --locked --manifest-path src/Cargo.toml -p offrig --test integration -- writeback_mutations_nonzero_exit 2>&1 \
      | grep -E 'test result' | head -n 1
  done
}

stage pin pin_checkout
stage filesystems filesystems
stage compile compile
upwb_patch() {
  sed -i 's/a-v2/a-v22/g' src/crates/offrig/tests/integration/daemon_writeback_m3.rs || return 1
  git -C src diff --stat -- crates/offrig/tests/integration/daemon_writeback_m3.rs
  for i in 1 2 3 4 5 6 7 8 9 10 11 12 13 14 15 16 17 18 19 20; do
    cargo test --locked --manifest-path src/Cargo.toml -p offrig --test integration -- writeback_mutations_nonzero_exit 2>&1 \
      | grep -E 'test result' | head -n 1
  done
}

stage mine_tmp_overlay mine /tmp ry03_rung2
stage mine_dev_shm mine /dev/shm ry03_r2_same_size
stage mine_tmp_again mine /tmp ry03_rung2
stage upstream_writeback_repeat upstream_writeback_repeat
stage upstream_writeback_longer_content upwb_patch
