#!/bin/sh
set -eu
PART=${1:?usage: run-pilot.sh rust|wf|report}
PIN=709816c7d34da9d44b962ac74896719bfb0a7aa1
WORK=${RIGYARD_WF_WORK:-/tmp/ry15-work}
TOOLCHAIN=${RIGYARD_WF_TOOLCHAIN:-1.99.1}
HERE=$(pwd)
PATCHES=$HERE/crates/busfactory-rigyard-wf/patch
DOCS=$HERE/docs/rigyard/ry-15

echo "PILOT|protocol|-|0|sha256|$(sha256sum "$DOCS/protocol.csv" | cut -d' ' -f1)"
echo "protocol.md $(sha256sum "$DOCS/protocol.md" | cut -d' ' -f1)"
echo "workload $(sha256sum "$HERE/tools/rigyard/ry-01/trace/workload.json" | cut -d' ' -f1)"
echo "kernel $(uname -srm)"
echo "cpus $(nproc)"
echo "rigyard commit $(git -C "$HERE" rev-parse HEAD 2>/dev/null || echo not-in-luggage)"

status=0
case "$PART" in
rust)
    cargo build --locked -p busfactory-rigyard-offrig --examples --bins
    for crate in busfactory-rigyard-offrig busfactory-rigyard-verify; do
        cargo test --locked -p "$crate" --test pilot_867 --no-fail-fast -- --nocapture --test-threads=1 || status=1
    done
    cargo test --locked -p busfactory-depot --test trace_853 --no-fail-fast -- --nocapture --test-threads=1 || status=1
    ;;
wf)
    mkdir -p "$WORK"
    if [ ! -d "$WORK/src/.git" ]; then
        git clone --quiet https://github.com/georgwinter89-cloud/wave-factory.git "$WORK/src"
    fi
    git -C "$WORK/src" checkout --quiet "$PIN"
    test "$(git -C "$WORK/src" rev-parse HEAD)" = "$PIN"
    test -z "$(git -C "$WORK/src" status --porcelain)"
    (cd "$WORK/src" && RUSTUP_TOOLCHAIN="$TOOLCHAIN" cargo build --release --locked -p wave-factory --target-dir "$WORK/target-native")
    rm -rf "$WORK/tree-feed"
    mkdir -p "$WORK/tree-feed"
    git -C "$WORK/src" archive HEAD | tar -x -C "$WORK/tree-feed"
    (cd "$WORK/tree-feed" && git apply "$PATCHES/wave-factory-admit.patch" && git apply "$PATCHES/wave-factory-queue-feed.patch")
    (cd "$WORK/tree-feed" && RUSTUP_TOOLCHAIN="$TOOLCHAIN" cargo build --release --locked -p wave-factory --target-dir "$WORK/target-feed")
    echo "native $(sha256sum "$WORK/target-native/release/wave-factory" | cut -d' ' -f1)"
    echo "patched $(sha256sum "$WORK/target-feed/release/wave-factory" | cut -d' ' -f1)"
    echo "admit.patch $(sha256sum "$PATCHES/wave-factory-admit.patch" | cut -d' ' -f1)"
    echo "queue-feed.patch $(sha256sum "$PATCHES/wave-factory-queue-feed.patch" | cut -d' ' -f1)"
    export RIGYARD_WF_NATIVE="$WORK/target-native/release/wave-factory"
    export RIGYARD_WF_PATCHED="$WORK/target-feed/release/wave-factory"
    export RIGYARD_WF_REQUIRE=1
    cargo build --locked -p busfactory-rigyard-wf -p busfactory-rigyard-cli -p busfactory-rigyard-launch
    cargo test --locked -p busfactory-rigyard-compat --test pilot_867 --no-fail-fast -- --nocapture --test-threads=1 || status=1
    ;;
report)
    python3 -I "$HERE/tools/rigyard/ry-15/report.py" --protocol "$DOCS/protocol.csv" --golden "$HERE/docs/rigyard/ry-01/trace-ledger.json" \
        --logs "$DOCS"/evidence/run-*.log --out "$DOCS/results" || status=1
    cat "$DOCS/results/report.md"
    ;;
esac
exit $status
