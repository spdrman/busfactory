#!/bin/sh
set -eu
PIN=709816c7d34da9d44b962ac74896719bfb0a7aa1
MODE=${1:-tests}
WORK=${RIGYARD_WF_WORK:-/tmp/ry07-work}
TOOLCHAIN=${RIGYARD_WF_TOOLCHAIN:-1.99.1}
mkdir -p "$WORK"

if [ ! -d "$WORK/src/.git" ]; then
    git clone --quiet https://github.com/georgwinter89-cloud/wave-factory.git "$WORK/src"
fi
git -C "$WORK/src" checkout --quiet "$PIN"
echo "source at $(git -C "$WORK/src" rev-parse HEAD)"
test "$(git -C "$WORK/src" rev-parse HEAD)" = "$PIN"
test -z "$(git -C "$WORK/src" status --porcelain)"

case "$MODE" in
tests)
    if [ ! -x "$WORK/target-native/release/wave-factory" ]; then
        (cd "$WORK/src" && RUSTUP_TOOLCHAIN="$TOOLCHAIN" cargo build --release --locked -p wave-factory --target-dir "$WORK/target-native")
    fi
    echo "native build: $(sha256sum "$WORK/target-native/release/wave-factory" | cut -d' ' -f1)"
    export RIGYARD_WF_SRC="$WORK/src"
    export RIGYARD_WF_NATIVE="$WORK/target-native/release/wave-factory"
    export RIGYARD_WF_TARGET="$WORK/target-patched"
    export RIGYARD_WF_TOOLCHAIN="$TOOLCHAIN"
    export RIGYARD_WF_REQUIRE=1
    shift || true
    cargo test --locked -p busfactory-rigyard-wf --no-fail-fast "$@" -- --nocapture --test-threads=1
    ;;
upstream)
    rm -rf "$WORK/tree-$2"
    mkdir -p "$WORK/tree-$2"
    git -C "$WORK/src" archive HEAD | tar -x -C "$WORK/tree-$2"
    if [ "$2" = "patched" ]; then
        (cd "$WORK/tree-patched" && git apply "$OLDPWD/crates/busfactory-rigyard-wf/patch/wave-factory-admit.patch")
    fi
    cd "$WORK/tree-$2"
    RUSTUP_TOOLCHAIN="$TOOLCHAIN" cargo test --locked -p wave-factory --test cli --target-dir "$WORK/target-upstream-$2" -- machine:: --test-threads=1
    ;;
esac
