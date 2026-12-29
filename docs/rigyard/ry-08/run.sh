#!/bin/sh
TC=${RIGYARD_WF_TOOLCHAIN:-1.99.1}
MODE=${1:-all}
status=0
export RUSTUP_TOOLCHAIN="$TC"
if [ "$MODE" = gates ] || [ "$MODE" = all ]; then
    rustup component add clippy rustfmt --toolchain "$TC" || echo "components: could not be added"
    echo "== rustfmt"
    cargo fmt -p busfactory-rigyard-wf -p busfactory-rigyard-admission -- --check || status=1
    echo "== clippy"
    cargo clippy --locked --keep-going --no-deps -p busfactory-rigyard-wf -p busfactory-rigyard-admission --all-targets -- -D warnings || status=1
fi
if [ "$MODE" = tests ] || [ "$MODE" = all ]; then
    echo "== tests"
    cargo test --locked -p busfactory-rigyard-admission --test closed_860 --test ledger_857 --no-fail-fast || status=1
    cargo test --locked -p busfactory-rigyard-wf --test cutover_860 --test admit_859 --test switch_859 --test settings_859 --test install_859 --no-fail-fast -- --nocapture --test-threads=2 || status=1
fi
echo "$MODE status=$status"
exit $status
