#!/usr/bin/env bash
# Publishes the workspace crates to the private cargo registry `busfactory` (index in .cargo/config.toml),
# dependencies first. Run by the `crates` job of release.yml.
#
#   tools/release-gate/publish-crates.sh [--plan]
#
# --plan prints the order and publishes nothing. Without it, CARGO_REGISTRIES_BUSFACTORY_TOKEN has to be set
# (Gitea wants the value as "Bearer <token>"). A crate version the registry already has is skipped, so a run
# that stopped halfway can be started again. Crates with `publish = false` (testkit, graph-causl) never go.
set -euo pipefail
cd "$(git rev-parse --show-toplevel)"
graph=$(mktemp) pathonly=$(mktemp)
trap 'rm -f "$graph" "$pathonly"' EXIT
plan=0
case ${1:-} in --plan) plan=1 ;; "") ;; *) echo "usage: publish-crates.sh [--plan]" >&2; exit 2 ;; esac

# A normal or build dependency on a workspace crate that is path-only (no version) cannot go to a registry:
# cargo package refuses it ("does not specify a version"). Fail the plan on it, before anything is published.
cargo metadata --format-version 1 --no-deps --locked | jq -r '
  .packages[] | select(.publish == null or (.publish | index("busfactory")))
  | . as $p | .dependencies[] | select(.kind != "dev" and .path != null and .req == "*")
  | "::error::\($p.name) depends on \(.name) by path only: add version = \"...\", registry = \"busfactory\""
' >"$pathonly"
if [ -s "$pathonly" ]; then cat "$pathonly" >&2; exit 1; fi

# One line per publishable crate: name, then the names of the workspace crates it needs at build time
# (normal and build dependencies; dev dependencies are stripped from the published manifest).
cargo metadata --format-version 1 --no-deps --locked | jq -r '
  [.packages[] | select(.publish == null or (.publish | index("busfactory")))] as $p
  | ($p | map(.name)) as $names
  | $p[] | [.name] + [.dependencies[] | select(.kind != "dev" and (.name as $n | $names | index($n))) | .name] | join(" ")
' >"$graph"

# Kahn's algorithm: each pass takes every crate whose dependencies are all done.
order=" "
total=$(wc -l <"$graph" | tr -d ' ')
done_n=0
while [ "$done_n" -lt "$total" ]; do
  progress=0
  while read -r name deps; do
    case "$order" in *" $name "*) continue ;; esac
    ready=1
    for d in $deps; do case "$order" in *" $d "*) ;; *) ready=0 ;; esac; done
    if [ $ready = 1 ]; then order="$order$name "; done_n=$((done_n + 1)); progress=1; fi
  done <"$graph"
  [ $progress = 1 ] || { echo "::error::dependency cycle among the crates to publish" >&2; exit 1; }
done

for name in $order; do echo "$name"; done
[ $plan = 0 ] || exit 0
: "${CARGO_REGISTRIES_BUSFACTORY_TOKEN:?CARGO_REGISTRIES_BUSFACTORY_TOKEN is not set}"

for name in $order; do
  echo "=== publish $name"
  if out=$(cargo publish --locked --registry busfactory -p "$name" 2>&1); then
    echo "$out"
  elif grep -Eqi 'already (exists|uploaded)' <<<"$out"; then
    echo "$name is already in the registry at this version, skipping"
  else
    echo "$out" >&2
    exit 1
  fi
done
