#!/bin/sh
d="$STUB_DIR"
echo "$*" >> "$d/calls"
[ "$1" = secret ] && exit 0
[ "$1" = config ] && exit 0
[ "$1 $2" = "service ls" ] && { echo depot-guard-mars; exit 0; }
if [ "$1 $2" = "node ls" ]; then echo mars; exit 0; fi
if [ "$1 $2" = "node inspect" ]; then
  for last; do :; done
  [ "$last" = mars ] || { echo "Error: No such node: $last" >&2; exit 1; }
  echo "$(cat "$d/avail") $(cat "$d/nodestate")"
  exit 0
fi
[ "$1" = service ] || exit 0
if [ -e "$d/gone" ]; then echo "Error: No such service: $*" >&2; exit 1; fi
if [ -e "$d/transient" ] && [ "$2" = inspect ]; then rm "$d/transient"; echo "Error response from daemon: rpc error: code = DeadlineExceeded desc = context deadline exceeded" >&2; exit 1; fi
outcome=$(cat "$d/outcome")
image=$(grep '^image ' "$d/spec" | cut -d' ' -f2)
if [ "$2" = inspect ]; then
  touch "$d/seen"
  case "$*" in
    *UpdateStatus.State*)
      [ -e "$d/updated" ] || exit 0
      n=$(cat "$d/polls"); n=$((n+1)); echo $n > "$d/polls"
      case "$outcome" in
        completed) [ $n -ge 2 ] && echo "completed started-1" || echo "updating started-1";;
        paused) [ $n -ge 2 ] && echo "paused started-1" || echo "updating started-1";;
        *) echo "updating started-1";;
      esac;;
    *UpdateStatus.StartedAt*) echo started-0;;
    *UpdateStatus.Message*) echo "update paused due to failure or early termination of task t1";;
    *ContainerSpec.Image*) echo "$image";;
    *Placement.Constraints*) echo "node.hostname==$(cat "$d/constraint" 2>/dev/null || echo mars)";;
    *) grep -E '^(secret|config|mount|env) ' "$d/spec";;
  esac
  exit 0
fi
if [ "$2" = ps ]; then
  case "$outcome" in
    pending|noroom) state="Pending 3 seconds ago"; error="no suitable node (insufficient resources on 1 node)";;
    paused) state="Failed 2 seconds ago"; error="task: non-zero exit (201)";;
    *) state="Running 5 seconds ago"; error="";;
  esac
  case "$*" in
    *.Error*) echo "$state $error";;
    *.Node*) case "$outcome" in pending|noroom) echo;; *) echo mars;; esac;;
    *.ID*) c=$(cat "$d/ids" 2>/dev/null || echo 0); c=$((c+1)); echo $c > "$d/ids"; [ -e "$d/churn" ] && echo "t$((c/3))|$state|$image" || echo "t0|$state|$image";;
    *.Image*) echo "$state|$image";;
    *) echo "$state";;
  esac
  exit 0
fi
[ "$2" = update ] || exit 0
if [ -e "$d/refuse" ] && case "$*" in *"-add source"*) true;; *) false;; esac; then echo "Error response from daemon: rpc error: code = InvalidArgument desc = $(cat "$d/refuse")" >&2; exit 1; fi
if [ ! -e "$d/seen" ]; then echo "Error response from daemon: rpc error: code = Unknown desc = update out of sequence" >&2; exit 1; fi
shift 2
cp "$d/spec" "$d/new"
removed=""
envtouched=""
fail() { echo "Error response from daemon: rpc error: code = InvalidArgument desc = $1" >&2; exit 1; }
drop() { grep -v "$1" "$d/new" > "$d/t"; mv "$d/t" "$d/new"; }
norm() { grep -v '^env ' "$1" | sort; grep '^env ' "$1"; }
while [ $# -gt 1 ]; do
  flag="$1"; shift
  case "$flag" in
    --detach) continue;;
  esac
  value="$1"; shift
  case "$flag" in
    --image) drop '^image '; echo "image $value" >> "$d/new";;
    --user) drop '^user '; echo "user $value" >> "$d/new";;
    --reserve-cpu) drop '^reserve-cpu '; echo "reserve-cpu $value" >> "$d/new";;
    --reserve-memory) drop '^reserve-memory '; echo "reserve-memory $value" >> "$d/new";;
    --args) drop '^args '; echo "args $value" >> "$d/new";;
    --env-add) key=${value%%=*}; drop "^env $key="; echo "env $value" >> "$d/new"; envtouched=1;;
    --secret-rm) removed="$removed secret:$value"; drop "^secret $value ";;
    --config-rm) removed="$removed config:$value"; drop "^config $value ";;
    --secret-add|--config-add)
      kind=${flag#--}; kind=${kind%-add}
      name=${value#source=}; name=${name%%,*}
      target=${value##*target=}
      case "$removed" in *"$kind:$name"*) fail "the same $kind $name was removed and added in one call";; esac
      other=$(grep "^$kind .* $target$" "$d/new" | head -n 1 | cut -d' ' -f2)
      [ -z "$other" ] || fail "$kind references '$other' and '$name' have a conflicting target: '$target'"
      echo "$kind $name $target" >> "$d/new";;
    --mount-add)
      dst=${value##*dst=}
      dst=${dst%%,*}
      grep -q "^mount $dst$" "$d/new" && fail "duplicate mount point: $dst"
      echo "mount $dst" >> "$d/new";;
    *) fail "unknown flag $flag";;
  esac
done
if [ -n "$envtouched" ]; then
  grep -v '^env ' "$d/new" > "$d/t"
  grep '^env ' "$d/new" | sort -r >> "$d/t"
  mv "$d/t" "$d/new"
fi
rm -f "$d/seen"
if [ "$(norm "$d/spec")" = "$(norm "$d/new")" ]; then
  rm -f "$d/updated" "$d/new"
  exit 0
fi
mv "$d/new" "$d/spec"
touch "$d/updated"
echo 0 > "$d/polls"
exit 0
