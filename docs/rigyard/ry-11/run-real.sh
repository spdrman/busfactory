#!/bin/sh
set -u
MODE=${1:-all}
PIN=37fc3e412b4085fe1c1d673aaec9d5f329b06637
TAG=v0.11.3
REPO=https://github.com/spiritledsoftware/offrig
WORK=$(mktemp -d /tmp/ry11-real.XXXXXX)

stage() {
    name=$1
    shift
    printf 'STAGE %s begin\n' "$name"
    "$@"
    printf 'STAGE %s rc=%s\n' "$name" "$?"
    return 0
}

red() {
    cargo build --locked -p busfactory-rigyard-offrig --examples || return 1
    RIGYARD_REQUIRE_REAL=1 cargo test --locked -p busfactory-rigyard-offrig --test real_863 --no-fail-fast -- --nocapture --test-threads=1
}

fetch_client() {
    git clone --quiet "$REPO.git" "$WORK/src" || return 1
    git -C "$WORK/src" checkout --quiet --detach "$PIN" || return 1
    test "$(git -C "$WORK/src" rev-parse HEAD)" = "$PIN" || return 1
    env -u OFFRIG_POSTHOG_API_KEY -u OFFRIG_POSTHOG_HOST -u OFFRIG_SENTRY_DSN RUSTUP_TOOLCHAIN=1.99.1 \
        cargo build --release --locked --manifest-path "$WORK/src/Cargo.toml" -p offrig -p offrigd --target-dir "$WORK/target-offrig" || return 1
    sha256sum "$WORK/target-offrig/release/offrig"
}

fetch_release() {
    case "$(uname -m)" in
    x86_64) triple=x86_64-unknown-linux-musl ;;
    aarch64) triple=aarch64-unknown-linux-musl ;;
    *) return 1 ;;
    esac
    archive=offrig-$TAG-$triple.tar.gz
    mkdir -p "$WORK/rel/x"
    curl -fsSL --retry 3 -o "$WORK/rel/$archive" "$REPO/releases/download/$TAG/$archive" || return 1
    curl -fsSL --retry 3 -o "$WORK/rel/$archive.sha256" "$REPO/releases/download/$TAG/$archive.sha256" || return 1
    want=$(awk '{print $1}' "$WORK/rel/$archive.sha256" | head -n1)
    got=$(sha256sum "$WORK/rel/$archive" | cut -d' ' -f1)
    printf 'archive %s published=%s computed=%s\n' "$archive" "$want" "$got"
    test "$want" = "$got" || return 1
    tar -xzf "$WORK/rel/$archive" -C "$WORK/rel/x" || return 1
    sha256sum "$WORK/rel/x/offrig-$TAG-$triple/bin/offrig"
}

green() {
    cargo build --locked -p busfactory-rigyard-offrig --examples || return 1
    client="$WORK/target-offrig/release/offrig"
    release=$(ls "$WORK"/rel/x/offrig-"$TAG"-*/bin/offrig 2>/dev/null | head -n1)
    RIGYARD_REQUIRE_REAL=1 RIGYARD_REAL_OFFRIG="$client" RIGYARD_REAL_OFFRIG_RELEASE="$release" \
        cargo test --locked -p busfactory-rigyard-offrig --test real_863 --no-fail-fast -- --nocapture --test-threads=1
}

case "$MODE" in
red) stage red red ;;
green)
    stage fetch_client fetch_client
    stage fetch_release fetch_release
    stage green green
    ;;
all)
    stage red red
    stage fetch_client fetch_client
    stage fetch_release fetch_release
    stage green green
    ;;
esac
