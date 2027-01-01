#!/bin/sh
set -u
MODE=${1:-all}

red() {
    RIGYARD_WF_REQUIRE=1 cargo test --locked -p busfactory-rigyard-wf --test wf_859 live_edit --no-fail-fast -- --nocapture --test-threads=1
}

green() {
    sh docs/rigyard/ry-07/run-wf.sh tests --test wf_859 live_edit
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
