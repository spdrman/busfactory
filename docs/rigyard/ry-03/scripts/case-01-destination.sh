#!/usr/bin/env bash
set -u
. "$(dirname "$0")/lib.sh"
mkdir -p "$RY03_OUT" "$RY03_WORK"
ry03_client_ident > "$RY03_OUT/client-ident.txt"
client_host=$(sed -n 's/^RY03-IDENT hostname=//p' "$RY03_OUT/client-ident.txt")
for mode in $RY03_MODES; do
  name=01-destination-${mode#--}
  run_id=ry03-01-${mode#--}-$$
  fixture=$(ry03_fresh_fixture "$name")
  cd "$fixture" || exit 2
  ry03_guarded_offrig "$name" "$mode" -e "RY03_RUN_ID=$run_id" -- cargo test -- pass_identity --nocapture
  remote_host=$(sed -n 's/^RY03-IDENT hostname=//p' "$RY03_OUT/$name/stdout.txt" | head -1)
  remote_dockerenv=$(sed -n 's/^RY03-IDENT dockerenv=//p' "$RY03_OUT/$name/stdout.txt" | head -1)
  remote_containerenv=$(sed -n 's/^RY03-IDENT containerenv=//p' "$RY03_OUT/$name/stdout.txt" | head -1)
  remote_run_id=$(sed -n 's/^RY03-IDENT run_id=//p' "$RY03_OUT/$name/stdout.txt" | head -1)
  local_count=$(ry03_local_exec_count "$run_id")
  if [ -n "$remote_host" ] && [ "$remote_host" != "$client_host" ] && [ "$remote_dockerenv$remote_containerenv" != falsefalse ] && [ "$remote_run_id" = "$run_id" ] && [ "$local_count" = 0 ]; then
    ry03_result "$name" PASS-CANDIDATE "remote host differs, container marker present, local executions $local_count"
  else
    ry03_result "$name" FAIL "remote_host=$remote_host client_host=$client_host dockerenv=$remote_dockerenv local_count=$local_count"
  fi
done
