#!/usr/bin/env bash
set -u
pin=37fc3e412b4085fe1c1d673aaec9d5f329b06637
tag=v0.11.3
repo=https://github.com/spiritledsoftware/offrig
work=$(mktemp -d /tmp/ry03-offrig-job.XXXXXX)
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
  sha256sum src/target/release/offrig src/target/release/offrigd
  printf 'source client posthog host strings: %s\n' "$(grep -c -a 'us.i.posthog.com' src/target/release/offrig)"
  printf 'source client sentry ingest strings: %s\n' "$(grep -c -a 'ingest.*sentry' src/target/release/offrig)"
}

quiet_env() {
  export HOME="$work/home" XDG_CONFIG_HOME="$work/home/.config" XDG_STATE_HOME="$work/home/.state" XDG_CACHE_HOME="$work/home/.cache"
  export OFFRIG_NO_TELEMETRY=1 DO_NOT_TRACK=1 OFFRIG_NO_UPDATE_NOTIFIER=1
  mkdir -p "$HOME"
}

probe_client() {
  quiet_env
  bin=$work/src/target/release/offrig
  "$bin" --version
  "$bin" telemetry status
  env -u OFFRIG_NO_TELEMETRY -u DO_NOT_TRACK "$bin" telemetry status
}

probe_no_fallback() (
  quiet_env
  bin=$work/src/target/release/offrig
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
  here=${RY03_ROOT:?}
  python3 -I "$here/scripts/classify.py" --exit 125 "$work/unknown.ndjson"
  python3 -I "$here/scripts/classify.py" --exit 125 "$work/gone.ndjson"
  ps -eo pid,args | grep -c "[t]ouch $marker"
)

upstream_tests() {
  cargo test --locked --manifest-path src/Cargo.toml -p offrig --lib -- \
    product_telemetry error:: telemetry:: sync::writeback provider::ssh loopback shim::tests::fallback_eligibility runner::tests 2>&1 | tail -n 40
  cargo test --locked --manifest-path src/Cargo.toml -p offrig-protocol 2>&1 | tail -n 15
}

stage pin pin_checkout
stage release_checksums release_checksums
stage release_contents release_contents
stage build build
stage probe_client probe_client
stage probe_no_fallback probe_no_fallback
stage upstream_tests upstream_tests
