#!/bin/sh
set -eu
PIN=709816c7d34da9d44b962ac74896719bfb0a7aa1
WORK=${RIGYARD_WF_WORK:-/tmp/ry14-work}
TOOLCHAIN=${RIGYARD_WF_TOOLCHAIN:-1.99.1}
HERE=$(pwd)
PATCHES=$HERE/crates/busfactory-rigyard-wf/patch
OUT=${RY14_OUT:-$HERE/docs/rigyard/ry-14/evidence}
mkdir -p "$WORK" "$OUT"

if [ ! -d "$WORK/src/.git" ]; then
    git clone --quiet https://github.com/georgwinter89-cloud/wave-factory.git "$WORK/src"
fi
git -C "$WORK/src" checkout --quiet "$PIN"
test "$(git -C "$WORK/src" rev-parse HEAD)" = "$PIN"
test -z "$(git -C "$WORK/src" status --porcelain)"

if [ ! -x "$WORK/target-native/release/wave-factory" ]; then
    (cd "$WORK/src" && RUSTUP_TOOLCHAIN="$TOOLCHAIN" cargo build --release --locked -p wave-factory --target-dir "$WORK/target-native")
fi

rm -rf "$WORK/tree-feed"
mkdir -p "$WORK/tree-feed"
git -C "$WORK/src" archive HEAD | tar -x -C "$WORK/tree-feed"
(cd "$WORK/tree-feed" && git apply "$PATCHES/wave-factory-admit.patch" && git apply "$PATCHES/wave-factory-queue-feed.patch")
(cd "$WORK/tree-feed" && RUSTUP_TOOLCHAIN="$TOOLCHAIN" cargo build --release --locked -p wave-factory --target-dir "$WORK/target-feed")

{
    echo "pin $PIN"
    echo "native $(sha256sum "$WORK/target-native/release/wave-factory" | cut -d' ' -f1)"
    echo "patched $(sha256sum "$WORK/target-feed/release/wave-factory" | cut -d' ' -f1)"
    echo "admit.patch $(sha256sum "$PATCHES/wave-factory-admit.patch" | cut -d' ' -f1)"
    echo "queue-feed.patch $(sha256sum "$PATCHES/wave-factory-queue-feed.patch" | cut -d' ' -f1)"
    echo "rigyard commit $(git -C "$HERE" rev-parse HEAD)"
    echo "kernel $(uname -srm)"
    echo "systemd $(command -v systemctl >/dev/null 2>&1 && systemctl --version | head -1 || echo none), /run/systemd/system: $(test -d /run/systemd/system && echo yes || echo no)"
    echo "cgroup $(grep ' cgroup2 ' /proc/mounts || echo none)"
    echo "uid $(id -u)"
    echo "rustc $(RUSTUP_TOOLCHAIN="$TOOLCHAIN" rustc -V)"
    echo "cargo-nextest $(command -v cargo-nextest || echo absent)"
    echo "cpus $(nproc)"
    echo "oom_kill $(grep '^oom_kill ' /proc/vmstat || echo no-counter)"
} | tee "$OUT/versions.txt"

export RIGYARD_WF_NATIVE="$WORK/target-native/release/wave-factory"
export RIGYARD_WF_PATCHED="$WORK/target-feed/release/wave-factory"
export RIGYARD_WF_SRC="$WORK/src"
export RIGYARD_WF_TREE="$WORK/tree-feed"
export RIGYARD_WF_REQUIRE=1

cargo build --locked -p busfactory-rigyard-wf -p busfactory-rigyard-cli -p busfactory-rigyard-launch
status=0
cargo test --locked -p busfactory-rigyard-compat --test compat_866 --no-fail-fast "$@" -- --nocapture --test-threads=1 > "$OUT/run.log" 2>&1 || status=1
grep '^ROW ' "$OUT/run.log" | sed 's/^ROW //' | sort > "$OUT/matrix.psv" || true
cargo clippy --locked --no-deps -p busfactory-rigyard-compat --all-targets -- -D warnings > "$OUT/clippy.log" 2>&1 || status=1
cargo test --locked -p busfactory-rigyard-compat --test docs_866 --no-fail-fast -- --nocapture --test-threads=1 > "$OUT/docs.log" 2>&1 || status=1
echo "=== MATRIX"
cat "$OUT/matrix.psv"
echo "=== TEST RESULT LINES"
grep -E '^(test |running |test result)' "$OUT/run.log" || true
echo "=== CLIPPY"
tail -n 25 "$OUT/clippy.log" | cut -c1-300
echo "=== DOCS TESTS"
grep -E '^(test |test result)' "$OUT/docs.log" || true
echo "=== FAILURES"
grep -n -A7 'panicked' "$OUT/run.log" "$OUT/docs.log" | cut -c1-1500 | head -150 || true
exit $status
