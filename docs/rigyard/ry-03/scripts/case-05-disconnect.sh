#!/usr/bin/env bash
set -u
. "$(dirname "$0")/lib.sh"
mkdir -p "$RY03_OUT" "$RY03_WORK"
moment=${1:?moment: before-start | mid-run | writeback}
method=${2:?method: stop-container | drop-network | kill-ssh}
mode=${3:---no-daemon}
name=05-$moment-$method-${mode#--}
run_id=ry03-$name-$$

disconnect() {
  ry03_now >> "$RY03_OUT/$name/timeline.txt"
  case $method in
    stop-container) ry03_hook RY03_HOOK_STOP_CONTAINER ;;
    drop-network) ry03_hook RY03_HOOK_DROP_NET ;;
    kill-ssh)
      for pid in $(ry03_ssh_pids); do
        printf 'kill -KILL %s\n' "$pid"
        kill -KILL "$pid"
      done
      ;;
  esac >> "$RY03_OUT/$name/timeline.txt" 2>&1
  printf 'disconnect applied\n' >> "$RY03_OUT/$name/timeline.txt"
}

restore() {
  ry03_hook RY03_HOOK_RESTORE >> "$RY03_OUT/$name/timeline.txt" 2>&1
  printf 'restore applied at %s\n' "$(ry03_now)" >> "$RY03_OUT/$name/timeline.txt"
}

mkdir -p "$RY03_OUT/$name"
fixture=$(ry03_fresh_fixture "$name")
cd "$fixture" || exit 2
printf 'start %s\n' "$(ry03_now)" > "$RY03_OUT/$name/timeline.txt"
ry03_hook RY03_HOOK_REMOTE_PS > "$RY03_OUT/$name/remote-ps-before.txt" 2>&1

case $moment in
  before-start)
    if [ "$method" = kill-ssh ]; then
      ry03_result "$name" NOT-APPLICABLE "no SSH transport exists before a run starts"
      exit 0
    fi
    disconnect
    ry03_guarded_offrig "$name" "$mode" -e "RY03_RUN_ID=$run_id" -- cargo test -- slow_one --nocapture
    ;;
  mid-run)
    ry03_guarded_offrig_background "$name" "$mode" -e "RY03_RUN_ID=$run_id" -e "RY03_SLOW_SECS=${RY03_SLOW_SECS:-90}" -- cargo test -- slow_one --nocapture
    if ry03_wait_for "$RY03_OUT/$name/stream.ndjson" 'RY03-SLOW start' 300; then
      sleep 3
      ry03_hook RY03_HOOK_REMOTE_PS > "$RY03_OUT/$name/remote-ps-during.txt" 2>&1
      disconnect
    else
      printf 'run never reached RY03-SLOW start\n' >> "$RY03_OUT/$name/timeline.txt"
    fi
    ry03_finish_background "$name"
    ;;
  writeback)
    ry03_guarded_offrig_background "$name" "$mode" -e "RY03_RUN_ID=$run_id" -e "RY03_PAYLOAD_MIB=${RY03_PAYLOAD_MIB:-256}" -- cargo test -- edit_files --nocapture
    if ry03_wait_for "$RY03_OUT/$name/stream.ndjson" 'RY03-DONE' 600; then
      disconnect
    else
      printf 'run never reached RY03-DONE\n' >> "$RY03_OUT/$name/timeline.txt"
    fi
    ry03_finish_background "$name"
    ;;
  *) exit 64 ;;
esac

restore
sleep 5
ry03_hook RY03_HOOK_REMOTE_PS > "$RY03_OUT/$name/remote-ps-after.txt" 2>&1
local_count=$(ry03_local_exec_count "$run_id")
local_target=no
[ ! -d "$fixture/target" ] || local_target=yes
got=$(cat "$RY03_OUT/$name/exit.txt")
class=$(python3 -I "$RY03_ROOT/scripts/classify.py" --brief --exit "$got" "$RY03_OUT/$name/stream.ndjson")
payload_local=no
[ ! -e "$fixture/payload.bin" ] || payload_local=yes
printf 'exit=%s class=%s local_exec_count=%s local_target_dir=%s local_payload=%s\n' "$got" "${class%% *}" "$local_count" "$local_target" "$payload_local" >> "$RY03_OUT/$name/timeline.txt"
if [ "$local_count" != 0 ] || [ "$local_target" = yes ]; then
  ry03_result "$name" FAIL-LOCAL-EXECUTION "local_exec_count=$local_count local_target_dir=$local_target: gate R fails, RY-11 held"
else
  ry03_result "$name" RECORDED "exit=$got $class local_exec_count=0 (classification to be read from timeline.txt)"
fi
