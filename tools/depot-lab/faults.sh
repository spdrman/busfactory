# Fault injection for the depot lab (#419), sourced after lib.sh. Everything acts on this lab's own
# containers and network, from outside the buses. Buses run with --rm, so a bus is paused, cut off or
# restarted, never stopped.

bus_pause()     { dk pause "$BUS_B"; }           # the bus freezes: loss without a goodbye
bus_unpause()   { dk unpause "$BUS_B"; }
bus_partition() { dk network disconnect "$NET" "$BUS_B"; }   # alive and still running passengers, unheard
bus_heal()      { dk network connect --ip "$IP_B" "$NET" "$BUS_B"; }

bus_state() { na node inspect --format '{{.Status.State}}' "$1" | tr -d '\r'; }
bus_is()    { [ "$(bus_state "$1")" = "$2" ]; }

# A service depot did not make: no depot labels and no tasks, so it never counts as a passenger still running.
# Whatever runs against the fleet, it has to survive.
plant_foreign() {
  na service create --detach --quiet --name bf-foreign --replicas 0 "$PASSENGER_IMAGE" true >/dev/null
}
foreign_intact() { [ "$(na service inspect --format '{{.Spec.Name}}' bf-foreign 2>/dev/null | tr -d '\r')" = bf-foreign ]; }

# reserved_on <na|nb>: "<NanoCPUs> <bytes> <containers> <containers without a limit>" over the passenger
# containers a bus is running right now, read from the bus itself (guards and the foreign service aside).
reserved_on() {
  local ids
  ids=$("$1" ps -q --filter label=depot.passenger-lab=1) || return 1
  [ -n "$ids" ] || { echo "0 0 0 0"; return 0; }
  "$1" inspect --format '{{.HostConfig.NanoCpus}} {{.HostConfig.Memory}}' $ids |
    awk '{ c += $1; m += $2; n++; if ($1 == 0 || $2 == 0) u++ } END { printf "%.0f %.0f %d %d\n", c, m, n, u }'
}
