#!/bin/sh
set -eu
PIN=709816c7d34da9d44b962ac74896719bfb0a7aa1
WORK=${RIGYARD_WF_WORK:-/tmp/ry12-work}
TOOLCHAIN=${RIGYARD_WF_TOOLCHAIN:-1.99.1}
HERE=$(pwd)
PATCHES=$HERE/crates/busfactory-rigyard-wf/patch
mkdir -p "$WORK"

if [ ! -d "$WORK/src/.git" ]; then
    git clone --quiet https://github.com/georgwinter89-cloud/wave-factory.git "$WORK/src"
fi
git -C "$WORK/src" checkout --quiet "$PIN"
test "$(git -C "$WORK/src" rev-parse HEAD)" = "$PIN"
test -z "$(git -C "$WORK/src" status --porcelain)"
echo "source at $PIN"

if [ ! -x "$WORK/target-native/release/wave-viewer" ]; then
    (cd "$WORK/src" && RUSTUP_TOOLCHAIN="$TOOLCHAIN" cargo build --release --locked -p wave-factory -p wave-viewer --target-dir "$WORK/target-native")
fi
echo "native wave-factory: $(sha256sum "$WORK/target-native/release/wave-factory" | cut -d' ' -f1)"

rm -rf "$WORK/tree-feed"
mkdir -p "$WORK/tree-feed"
git -C "$WORK/src" archive HEAD | tar -x -C "$WORK/tree-feed"
(cd "$WORK/tree-feed" && git apply "$PATCHES/wave-factory-admit.patch")
if [ -f "$PATCHES/wave-factory-queue-feed.patch" ]; then
    (cd "$WORK/tree-feed" && git apply "$PATCHES/wave-factory-queue-feed.patch")
fi
(cd "$WORK/tree-feed" && RUSTUP_TOOLCHAIN="$TOOLCHAIN" cargo build --release --locked -p wave-factory -p wave-viewer --target-dir "$WORK/target-feed")
echo "patched wave-factory: $(sha256sum "$WORK/target-feed/release/wave-factory" | cut -d' ' -f1)"

export RIGYARD_WF_NATIVE="$WORK/target-native/release/wave-factory"
export RIGYARD_WF_PATCHED="$WORK/target-feed/release/wave-factory"
export RIGYARD_WF_VIEWER="$WORK/target-feed/release/wave-viewer"
export RIGYARD_WF_REQUIRE=1

cargo build --locked -p busfactory-rigyard-wf -p busfactory-rigyard-verify
status=0
cargo test --locked -p busfactory-rigyard-verify --no-fail-fast "$@" -- --nocapture --test-threads=1 || status=1
cargo test --locked -p busfactory-rigyard-wf --no-fail-fast --test device_864 --test admit_859 --test settings_859 --test switch_859 --test install_859 -- --nocapture --test-threads=1 || status=1
cargo test --locked -p busfactory-testkit --test workspace -- --nocapture || status=1
exit $status
