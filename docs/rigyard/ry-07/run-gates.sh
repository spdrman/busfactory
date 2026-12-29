#!/bin/sh
TC=${RIGYARD_WF_TOOLCHAIN:-1.99.1}
MODE=${1:-all}
status=0
rustup component add clippy rustfmt --toolchain "$TC" || echo "components: could not be added"
echo "== rustfmt"
cargo "+$TC" fmt -p busfactory-rigyard-wf -- --check || status=1
echo "== clippy"
cargo "+$TC" clippy --locked --keep-going --no-deps -p busfactory-rigyard-wf --all-targets -- -D warnings || status=1
if [ "$MODE" = all ]; then
    echo "== tests"
    sh docs/rigyard/ry-07/run-wf.sh tests || status=1
fi
echo "gates status=$status"
exit $status
