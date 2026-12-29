#!/usr/bin/env bash
RY03_OFFRIG_PIN=37fc3e412b4085fe1c1d673aaec9d5f329b06637
RY03_ROOT=${RY03_ROOT:-$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)}
RY03_RIG=${RY03_RIG:-ry03}
RY03_OUT=${RY03_OUT:-$PWD/ry03-evidence}
RY03_WORK=${RY03_WORK:-$PWD/ry03-work}
RY03_OFFRIG=${RY03_OFFRIG:-offrig}
RY03_MODES=${RY03_MODES:-"--no-daemon daemon"}

ry03_quiet_env() {
  export OFFRIG_NO_TELEMETRY=1 DO_NOT_TRACK=1 OFFRIG_NO_UPDATE_NOTIFIER=1
}

ry03_now() {
  date -u +%Y-%m-%dT%H:%M:%SZ
}

ry03_argv_ok() {
  [ "${1:-}" = run ] || return 1
  shift
  local rig="" json=0 report=0 sep=0
  while [ $# -gt 0 ]; do
    case $1 in
      --)
        sep=1
        [ $# -gt 1 ] || return 1
        break
        ;;
      --rig)
        shift
        rig=${1:-}
        case $rig in "" | -*) return 1 ;; esac
        ;;
      --rig=*) rig=${1#--rig=} ;;
      --json=stream) json=1 ;;
      --report-file)
        shift
        [ -n "${1:-}" ] || return 1
        report=1
        ;;
      --no-daemon) ;;
      --conflict) shift ;;
      -e | --env)
        shift
        case ${1:-} in *=*) ;; *) return 1 ;; esac
        ;;
      *) return 1 ;;
    esac
    shift
  done
  [ "$sep" = 1 ] && [ -n "$rig" ] && [ "$rig" != local ] && [ "$json" = 1 ] && [ "$report" = 1 ]
}

ry03_ps_snapshot() {
  ps -eo pid=,ppid=,etime=,args= | grep -E 'ry03|offrig|cargo|rustc|matrix-|ssh ' | grep -v -E 'grep -E|ry03_ps_snapshot' || true
}

ry03_local_exec_count() {
  local run_id=$1 count=0 listing
  listing=$(ps -eo args= | grep -F -e "ry03-canary-$run_id" -e '/target/debug/deps/matrix-' | grep -v -F 'grep' || true)
  [ -z "$listing" ] || count=$(printf '%s\n' "$listing" | wc -l | tr -d ' ')
  [ ! -e "/tmp/ry03-canary-$run_id" ] || count=$((count + 1))
  printf '%s\n' "$count"
}

ry03_hook() {
  local name=$1 value
  value=${!name:-}
  if [ -z "$value" ]; then
    printf 'UNKNOWN hook %s is not set\n' "$name"
    return 0
  fi
  bash -c "$value"
}

ry03_ssh_pids() {
  [ -n "${RY03_HOST:-}" ] || return 0
  ps -eo pid=,args= | awk -v host="$RY03_HOST" '$2 ~ /(^|\/)ssh:?$/ && (index($0, host) || ($0 ~ /offrig/ && index($0, "[mux]"))) { print $1 }'
}

ry03_wait_for() {
  local file=$1 pattern=$2 limit=$3 waited=0
  while ! grep -q -F -e "$pattern" "$file" 2>/dev/null; do
    sleep 0.2
    waited=$((waited + 1))
    [ "$waited" -lt $((limit * 5)) ] || return 1
  done
}

ry03_fresh_fixture() {
  local name=$1 dir
  dir=$RY03_WORK/$name
  mkdir -p "$dir"
  cp -R "$RY03_ROOT/fixture/." "$dir/"
  (
    cd "$dir" || exit 1
    git init -q .
    git config user.email ry03@example.invalid
    git config user.name ry03
    printf 'gone\n' > delete_me.txt
    git add -A
    git commit -q -m fixture
  )
  printf '%s\n' "$dir"
}

ry03_guarded_offrig() {
  local name=$1 mode=$2 dir
  shift 2
  dir=$RY03_OUT/$name
  mkdir -p "$dir"
  local extra=()
  while [ $# -gt 0 ] && [ "$1" != -- ]; do
    extra+=("$1")
    shift
  done
  local argv=(run --rig "$RY03_RIG" --json=stream --report-file "$dir/report.json")
  [ "$mode" != --no-daemon ] || argv+=(--no-daemon)
  argv+=("${extra[@]}" "$@")
  ry03_argv_ok "${argv[@]}" || {
    printf 'refused argv: %s\n' "${argv[*]}" >&2
    return 64
  }
  ry03_quiet_env
  printf '%s\n' "${argv[*]}" > "$dir/argv.txt"
  ry03_ps_snapshot > "$dir/client-ps-before.txt"
  ry03_now > "$dir/started.txt"
  "$RY03_OFFRIG" "${argv[@]}" > "$dir/stream.ndjson" 2> "$dir/stderr.txt"
  local code=$?
  ry03_now > "$dir/ended.txt"
  printf '%s\n' "$code" > "$dir/exit.txt"
  ry03_ps_snapshot > "$dir/client-ps-after.txt"
  python3 -I "$RY03_ROOT/scripts/classify.py" --exit "$code" --reassemble "$dir" "$dir/stream.ndjson" > "$dir/classification.json"
  return 0
}

ry03_guarded_offrig_background() {
  local name=$1 mode=$2 dir
  shift 2
  dir=$RY03_OUT/$name
  mkdir -p "$dir"
  local extra=()
  while [ $# -gt 0 ] && [ "$1" != -- ]; do
    extra+=("$1")
    shift
  done
  local argv=(run --rig "$RY03_RIG" --json=stream --report-file "$dir/report.json")
  [ "$mode" != --no-daemon ] || argv+=(--no-daemon)
  argv+=("${extra[@]}" "$@")
  ry03_argv_ok "${argv[@]}" || {
    printf 'refused argv: %s\n' "${argv[*]}" >&2
    return 64
  }
  ry03_quiet_env
  printf '%s\n' "${argv[*]}" > "$dir/argv.txt"
  ry03_ps_snapshot > "$dir/client-ps-before.txt"
  ry03_now > "$dir/started.txt"
  (
    "$RY03_OFFRIG" "${argv[@]}" > "$dir/stream.ndjson" 2> "$dir/stderr.txt"
    printf '%s\n' "$?" > "$dir/exit.txt"
    ry03_now > "$dir/ended.txt"
  ) &
  RY03_BG_PID=$!
}

ry03_finish_background() {
  local name=$1 dir code
  dir=$RY03_OUT/$name
  wait "$RY03_BG_PID"
  code=$(cat "$dir/exit.txt")
  ry03_ps_snapshot > "$dir/client-ps-after.txt"
  python3 -I "$RY03_ROOT/scripts/classify.py" --exit "$code" --reassemble "$dir" "$dir/stream.ndjson" > "$dir/classification.json"
}

ry03_client_ident() {
  printf 'RY03-IDENT hostname=%s\nRY03-IDENT osrelease=%s\nRY03-IDENT dockerenv=%s\n' "$(hostname)" "$(uname -r)" "$([ -e /.dockerenv ] && echo true || echo false)"
}

ry03_result() {
  printf 'RESULT case=%s verdict=%s detail=%s\n' "$1" "$2" "$3" | tee -a "$RY03_OUT/results.txt"
}
