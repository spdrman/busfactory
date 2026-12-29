#!/usr/bin/env bash
set -u
set -o pipefail
export RUSTUP_TOOLCHAIN=1.99.1
pin=37fc3e412b4085fe1c1d673aaec9d5f329b06637
repo=https://github.com/spiritledsoftware/offrig
work=$(mktemp -d /tmp/ry09-rung2.XXXXXX)
tdir=${CARGO_TARGET_DIR:-$work/src/target}
cd "$work" || exit 2

stage() {
  name=$1
  shift
  printf 'STAGE %s begin\n' "$name"
  "$@"
  printf 'STAGE %s rc=%s\n' "$name" "$?"
  return 0
}

pin_checkout() {
  git clone --quiet "$repo.git" src || return 1
  git -C src checkout --quiet --detach "$pin" || return 1
  [ "$(git -C src rev-parse HEAD)" = "$pin" ] && printf 'head=%s\n' "$pin"
}

build() {
  env -u OFFRIG_POSTHOG_API_KEY -u OFFRIG_POSTHOG_HOST -u OFFRIG_SENTRY_DSN \
    cargo build --release --locked --manifest-path src/Cargo.toml -p offrig -p offrigd || return 1
  sha256sum "$tdir/release/offrig" "$tdir/release/offrigd"
}

quiet_env() {
  export HOME="$work/home" XDG_CONFIG_HOME="$work/home/.config" XDG_STATE_HOME="$work/home/.state" XDG_CACHE_HOME="$work/home/.cache"
  export OFFRIG_NO_TELEMETRY=1 DO_NOT_TRACK=1 OFFRIG_NO_UPDATE_NOTIFIER=1
  mkdir -p "$HOME"
}

new_marker() {
  cat /proc/sys/kernel/random/uuid
}

marked_pids() {
  for environ in /proc/[0-9]*/environ; do
    pid=${environ#/proc/}
    pid=${pid%/environ}
    if tr '\0' '\n' < "$environ" 2>/dev/null | grep -qx "RIGYARD_ATTEMPT_ID=$1"; then
      printf '%s\n' "$pid"
    fi
  done
}

count_marked() {
  marked_pids "$1" | wc -l | tr -d ' '
}

listing() {
  for pid in $(marked_pids "$1"); do
    printf 'pid=%s state=%s pgid=%s cmd=%s\n' "$pid" "$(awk '{print $3}' /proc/$pid/stat 2>/dev/null)" "$(awk '{print $5}' /proc/$pid/stat 2>/dev/null)" "$(tr '\0' ' ' < /proc/$pid/cmdline 2>/dev/null | cut -c1-60)"
  done
  echo RIGYARD-PROBE-COMPLETE
}

tokens() {
  grep -cx "$1" "$work/side-effects.txt" 2>/dev/null || true
}

wait_for() {
  limit=$(( $2 * 10 ))
  n=0
  while [ "$n" -lt "$limit" ]; do
    if eval "$1"; then return 0; fi
    sleep 0.1
    n=$((n + 1))
  done
  return 1
}

start_client() {
  (
    cd "$proj" || exit 2
    exec "$bin" _loopback --worker "$worker" -- sh -c "$2"
  ) > "$work/$1.out" 2> "$work/$1.err" &
  client=$!
}

worker_of() {
  for stat in /proc/[0-9]*/stat; do
    awk -v parent="$client" '$4 == parent { print $1 }' "$stat" 2>/dev/null
  done | head -n1
}

report() {
  printf 'R2|%s|%s\n' "$1" "$2"
}

kill_marked() {
  for pid in $(marked_pids "$1"); do kill -KILL "$pid" 2>/dev/null; done
}

exp_a() {
  m=$(new_marker)
  start_client A "exec env RIGYARD_ATTEMPT_ID=$m sleep 20"
  wait_for "[ \$(count_marked $m) -ge 1 ]" 60 || report A "never started"
  before=$(count_marked "$m")
  kill -KILL "$client"
  wait "$client" 2>/dev/null
  report A "client SIGKILLed while the command ran; processes with the marker before=$before"
  for after in 1 2 5; do
    sleep "$after"
    report A "after +${after}s more: marked processes=$(count_marked "$m")"
  done
  listing "$m"
  kill_marked "$m"
}

exp_b() {
  m=$(new_marker)
  rm -f "$work/b.done"
  start_client B "echo $m >> $work/side-effects.txt; touch $work/b.done; exec env RIGYARD_ATTEMPT_ID=$m sleep 3"
  wait_for "[ -e $work/b.done ]" 60 || report B "never finished the side effect"
  kill -KILL "$client"
  wait "$client" 2>/dev/null
  report B "client SIGKILLed right after the command wrote its token; tokens=$(tokens "$m")"
  sleep 5
  report B "after 5 s: marked processes=$(count_marked "$m") tokens=$(tokens "$m")"
  listing "$m"
  kill_marked "$m"
}

exp_c() {
  m=$(new_marker)
  start_client C "exec env RIGYARD_ATTEMPT_ID=$m sleep 20"
  wait_for "[ \$(count_marked $m) -ge 1 ]" 60 || report C "never started"
  kill -TERM "$client"
  wait "$client" 2>/dev/null
  code=$?
  report C "client SIGTERMed while the command ran; client exit=$code marked processes right after=$(count_marked "$m")"
  sleep 3
  report C "after 3 s: marked processes=$(count_marked "$m")"
  listing "$m"
  kill_marked "$m"
}

exp_d() {
  m=$(new_marker)
  start_client D "exec env RIGYARD_ATTEMPT_ID=$m sh -c 'trap \"\" TERM HUP; sleep 6; echo $m >> $work/side-effects.txt'"
  wait_for "[ \$(count_marked $m) -ge 1 ]" 60 || report D "never started"
  kill -TERM "$client"
  sleep 2
  report D "after SIGTERM to the client and 2 s: client alive=$(kill -0 "$client" 2>/dev/null && echo yes || echo no) marked processes=$(count_marked "$m")"
  kill -KILL "$client" 2>/dev/null
  wait "$client" 2>/dev/null
  report D "client SIGKILLed after the command ignored the stop: marked processes=$(count_marked "$m")"
  sleep 8
  report D "after 8 s: marked processes=$(count_marked "$m") tokens=$(tokens "$m")"
  listing "$m"
  kill_marked "$m"
}

exp_e() {
  m=$(new_marker)
  start_client E "sleep 4; echo $m >> $work/side-effects.txt"
  sleep 2
  frozen=$(worker_of)
  kill -STOP "$frozen" 2>/dev/null
  sleep 4
  report E "worker frozen for 4 s while the command runs"
  kill -CONT "$frozen" 2>/dev/null
  wait "$client" 2>/dev/null
  report E "worker resumed; client exit=$? tokens=$(tokens "$m")"
}

exp_f() {
  m=$(new_marker)
  start_client F "exec env RIGYARD_ATTEMPT_ID=$m sh -c 'sleep 5; echo $m >> $work/side-effects.txt'"
  wait_for "[ \$(count_marked $m) -ge 1 ]" 60 || report F "never started"
  victim=$(worker_of)
  kill -KILL "$victim" 2>/dev/null
  wait "$client" 2>/dev/null
  report F "worker SIGKILLed while the command ran; client exit=$? marked processes right after=$(count_marked "$m")"
  sleep 8
  report F "after 8 s: marked processes=$(count_marked "$m") tokens=$(tokens "$m")"
  listing "$m"
  kill_marked "$m"
}

exp_g() {
  m=$(new_marker)
  start_client G "exec env RIGYARD_ATTEMPT_ID=$m sh -c 'trap \"sleep 3; echo $m >> $work/side-effects.txt; exit 143\" TERM; sleep 30 & wait'"
  wait_for "[ \$(count_marked $m) -ge 1 ]" 60 || report G "never started"
  kill -TERM "$client"
  wait "$client" 2>/dev/null
  report G "client SIGTERMed, command takes 3 s to wind down; client exit=$? tokens right after=$(tokens "$m")"
  sleep 4
  report G "after 4 s: marked processes=$(count_marked "$m") tokens=$(tokens "$m")"
  kill_marked "$m"
}

experiments() {
  quiet_env
  bin=$tdir/release/offrig
  worker=$tdir/release/offrigd
  proj=$work/proj
  mkdir -p "$proj"
  (cd "$proj" && git init -q . && git config user.email a@b.invalid && git config user.name ry09 && printf 'x\n' > f && git add f && git commit -q -m init) || return 1
  : > "$work/side-effects.txt"
  "$bin" --version
  "$bin" telemetry status
  printf 'uid=%s\n' "$(id -u)"
  for e in a b c d e f g; do
    printf 'EXPERIMENT %s begin\n' "$e"
    "exp_$e"
    printf 'EXPERIMENT %s end\n' "$e"
  done
  sort "$work/side-effects.txt" | uniq -c | awk '$1 > 1 {print "DUPLICATE TOKEN " $2 " x" $1}'
  printf 'token lines=%s distinct=%s\n' "$(wc -l < "$work/side-effects.txt")" "$(sort -u "$work/side-effects.txt" | wc -l)"
}

stage pin pin_checkout
stage build build
stage experiments experiments
