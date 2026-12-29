#!/bin/sh
set -u
MODE=${1:-all}

red() {
    RIGYARD_WF_REQUIRE=1 cargo test --locked -p busfactory-rigyard-wf --test cutover_860 with_the_real_binary --no-fail-fast -- --nocapture --test-threads=1
}

green() {
    sh docs/rigyard/ry-07/run-wf.sh tests --test cutover_860 with_the_real_binary
}

case "$MODE" in
red) red ;;
green) green ;;
all)
    echo "STAGE red begin"
    red
    echo "STAGE red rc=$?"
    echo "STAGE green begin"
    green
    echo "STAGE green rc=$?"
    ;;
esac
