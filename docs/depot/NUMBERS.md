# Depot numbers

One definition for every number the depot reports. The code that computes them is `crates/busfactory-depot-core/src/stats.rs`. The sampler in the coordinator (`crates/busfactory-depot/src/coordinator/series.rs`, P13 #993) folds the journal once a minute and caches one `Load`; `GET /v1/series` serves the buckets behind it, `FleetStatus.load` and `QueueResponse.load` carry that one value, and `depot status`, `depot queue`, `depot report`, the MCP reply and the screen print it through P14 (#994). A docs test (`crates/busfactory-depot-core/tests/stats_991.rs`) fails when a field of `Load` or of a series point has no row in the first table.

Counting rules:

- A passenger is accepted once and leaves once, however many trips it had.
- A retry, an auto retry, a reclaim and a pin stop requeue a trip. They are not a second arrival and not a finish.
- Any trip that has a later trip of the same passenger is a requeue, whatever its own ending.
- finished is succeeded plus failed. Timed out, cancelled and expired passengers are never completions.
- in_system at the end of a window equals in_system at its start plus accepted minus finished, ended_early and left_unserved.
- Percentiles use the nearest rank: the value at position ceil(n times percent over 100) of the sorted samples. A p50 needs 5 samples and a p95 needs 20, under that the value is absent and the count stays.
- A rate needs 20 events. The window widens from 15 to 30 to 60 minutes until it has them, and under 20 in the hour only the counts are given.
- A size is the reserved cpu times the class mean run time, frozen at submit.

| field | unit | definition | window | floor |
|---|---|---|---|---|
| `state` | word | ok, busy, overloaded or held. Overloaded when clear_ms stays above the threshold (`fleet.overload_clear_seconds`, 3600 by default, above 0 and below `limits.queue_timeout_seconds`; where the queue timeout is shorter than two hours and the key is not set, half the timeout) for 15 minutes or a passenger expired in the last hour; back down only after 15 minutes under half of it. Busy above a quarter of it. Held when everything queued waits by rule. | 15 minutes each way | none |
| `clear_ms` | ms | Passengers waiting for room divided by service_rate_per_hour. Absent when there is no service rate. | tick | needs a service rate |
| `accepted_per_hour` | rate | Passengers accepted per hour, with the events and the window it used. | 15, 30, then 60 minutes | 20 events |
| `finished_per_hour` | rate | Passengers finished per hour, with the events and the window it used. | 15, 30, then 60 minutes | 20 events |
| `events` | events | Events counted inside window_ms, shown when per_hour is absent. | rate window | none |
| `window_ms` | ms | The widest window the rate looked at: 15, 30 or 60 minutes, whichever first held 20 events, else 60. | rate window | none |
| `per_hour` | per hour | Events times an hour over window_ms. Absent under 20 events. | rate window | 20 events |
| `service_rate_per_hour` | per hour | Passengers finished per hour of busy time, measured from 10 finishes, else the nominal capacity. | busy time | 10 finishes to measure |
| `service_rate_source` | word | measured or nominal: where service_rate_per_hour came from. | same as service_rate_per_hour | none |
| `offered_load` | ratio | Accepted per hour over service_rate_per_hour. | rate window | 20 events and a service rate |
| `in_system` | passengers | Accepted and not yet finished, ended early or left unserved. In a bucket: last and max. | tick | none |
| `queued` | passengers | In the system and not running. | tick | none |
| `running` | passengers | In the system with a trip started and not ended. | tick | none |
| `waiting_for_room` | passengers | Queued and waiting for a bus to have room. | tick | none |
| `waiting_by_rule` | passengers | Queued and waiting by rule: a cache key chain, a backoff, a paused bus, one at a time on the bench bus, the queue cap. | tick | none |
| `oldest_pending_age_ms` | ms | How long the oldest passenger still waiting for a first or later start has been waiting, in the fleet or in one queue. The per-queue number #970 calls oldest_wait_ms is this one. | tick | none |
| `queue_wait_ms_day` | ms | Accepted to first start over the last day, in the fleet or in one queue, with the floors of queue_wait_ms. | day | 5 samples for a p50, 20 for a p95 |
| `queue_wait_ms` | ms | Accepted to first start, once per passenger, the still waiting (their wait so far) and the expired included. `depot status` sends it twice: as queue_wait_spread_hour and queue_wait_spread_day with the floors, and under the old keys queue_wait_ms_hour and queue_wait_ms_day as plain numbers for older clients (nearest rank with no floor, 0 when empty). Per profile in queue_wait_by_profile_hour and queue_wait_by_profile_day. A p95 that lands on a passenger still waiting prints as "at least". p50, p95 and the count of samples. | hour or day | 5 samples for a p50, 20 for a p95 |
| `requeue_wait_ms` | ms | The wait of a later trip of a passenger: its trip created to its start, or to now while it waits. In `depot status` as requeue_wait_ms_hour and requeue_wait_ms_day, apart from queue_wait_ms. | hour or day | 5 samples for a p50, 20 for a p95 |
| `still_waiting` | passengers | Passengers whose current trip waits in the queue now, counted in queue_wait_ms and requeue_wait_ms with their wait so far. | tick | none |
| `expired_day` | passengers | Passengers that timed out in the queue in the last day, counted in queue_wait_ms with their wait when they left. | day | none |
| `time_to_placement_ms` | ms | Accepted to handed to a bus, what `depot tune` prints as time to placement (its JSON key is still queue_wait). Not the same interval as queue_wait_ms. | 7 days | none |
| `run_ms` | ms | Start to end of a trip. p50, p95 and the count of samples. | hour or day | 5 samples for a p50, 20 for a p95 |
| `count` | samples | How many samples a spread was computed from. | same as its spread | none |
| `p50` | ms | Nearest rank median of a spread. Absent under 5 samples. | same as its spread | 5 samples |
| `p95` | ms | Nearest rank 95th percentile of a spread. Absent under 20 samples. | same as its spread | 20 samples |
| `at_ms` | ms | Start of the bucket, in epoch milliseconds. | bucket | none |
| `accepted` | passengers | Accepted in the bucket, a passenger once however many trips it had. | bucket | none |
| `started` | passengers | First start of a passenger in the bucket. A trip that starts again after a requeue is not counted. | bucket | none |
| `finished` | passengers | Settled as succeeded or failed: the command reached its own exit. | bucket | none |
| `succeeded` | passengers | The part of finished that succeeded. | bucket | none |
| `ended_early` | passengers | Timed out while running, cancelled after start, or lost with its bus. Never a completion. | bucket | none |
| `left_unserved` | passengers | Expired in the queue or cancelled before start. Never a completion. | bucket | none |
| `requeued` | trips | Trips ended by a retry, an auto retry, a reclaim or a pin stop. Never an arrival and never a finish. | bucket | none |
| `last` | passengers | A level at the end of the bucket. When buckets fold, the last bucket value. | bucket | none |
| `max` | passengers | The larger of a level at the start and at the end of the bucket. When buckets fold, the largest. | bucket | none |
| `partial` | flag | True when the bucket overlaps a coordinator outage (the `outage:` rows in the journal's `meta`), or, for a bus point, when the coordinator did not sample that bus in every minute of it (after a restart the levels it held in memory are gone). Counts in a partial bucket come from the journal and stay right. When buckets fold, true if any was. | bucket | none |
| `queues` | map | One `Load` per queue, by queue name, inside the fleet's `Load`. A passenger is in the fleet's numbers once and in one queue's, so a bus lent to another queue is counted once in the fleet total. Absent when empty. | tick | none |
| `groups_active` | groups | How many groups have a passenger queued or running at the tick. A passenger sent with no group counts under `@principal`, or `@principal/project` when it names a project, so it never shares a name with a group. A label, never a quota. Absent when 0. | tick | none |
| `groups` | map | Per group name, the passengers `queued` (not started) and `running` (started, not finished) at the tick, so it agrees with `queued` and `running` of the same `Load`. Same counting as `groups_active`. Absent when empty. | tick | none |
| `reserved_cpu_millis` | millicpus | A bus's reserved cpu at the tick, last and largest, from what the dispatch pass holds. No call goes to the bus. | bucket | none |
| `measured_cpu_busy_pct` | percent | A bus's measured cpu busy share at the tick, last and largest, from its last load report. 0 when the bus reports none. | bucket | none |
| `window` | word | The span a series covers: 1h (60 points of 1 minute), 6h (72 of 5 minutes) or 24h (96 of 15 minutes). | request | none |
| `step_ms` | ms | The width of one point of a series. Counts are added across the minutes a point folds, levels keep the last and the largest. | window | none |
| `observed_at_ms` | ms | When the coordinator answered, in epoch milliseconds. | request | none |
| `queue` | word | The queue a series is for, or absent for the whole fleet. | request | none |
| `points` | buckets | The buckets of a series, oldest first, ending at the last whole minute the tick folded. | window | none |
| `advice` | object | What the depot can say about how many passengers the fleet runs at once, inside every `Load` (the fleet's and each queue's). Read from the hourly buckets of the last 7 days, never per profile. | 7 days | see evidence |
| `evidence` | word | measured when the floors below are met, not_enough_data when they are not, no_queue when nothing waited for room in the window (then only the nominal seats are given), unknown when a newer coordinator sends a word this build does not know. | 7 days | none |
| `busy_minutes` | minutes | Minutes of the last 7 days in which at least one passenger waited for room, at the end of the minute. | 7 days | 120 for a measured number |
| `busy_periods` | periods | Runs of busy minutes; two busy minutes more than 15 minutes apart belong to different periods, and an unbroken stretch is cut into blocks of 2 hours that count as separate periods, so a fleet that stays saturated still gets a number. | 7 days | 3 for a measured number |
| `seats` | passengers | How many passengers the fleet ran at once while something waited for room: p50 and p95 over the busy minutes. Absent under the floors of evidence. Read with the mix it was measured on. | 7 days | 120 busy minutes in 3 busy periods |
| `nominal_seats` | passengers | The arithmetic: per bus the smaller of its cpus over the mean reserved cpu and its memory over the mean reserved memory of the recent mix, added over the buses of the scope. Marked nominal because nobody measured it. | recent legs | a mix with a known reservation |
| `seats_by_peak` | passengers | The same arithmetic with the measured peak memory instead of the reservation: the p95 of the peak of a class (`peak_anon_bytes`, else the peak memory, as the reserve hint reads it) for classes with 20 runs or more, the rest counted at their reservation. The gap to nominal_seats is hardware the depot holds and nobody uses. | recent legs | 20 runs per class |
| `binds` | map | Per bus, the limit that binds the nominal seats: cpu or memory. Ties say cpu. Absent when empty. | recent legs | none |
| `binds_by_peak` | map | Per bus, the limit that binds seats_by_peak. Absent when empty. | recent legs | none |
| `apart` | flag | True when seats (p50) and nominal_seats are more than 1.5 times apart either way; print both and say so. | 7 days | both present |
| `groups` | groups | Distinct `submit_group` values of passengers accepted in busy minutes (P15 #995 writes the column; 0 until then). | 7 days | none |
| `agents` | agents | Seats p50 over the passengers one group keeps in the system (mean in_system over busy minutes divided by groups). Only from 3 groups; under that the advice speaks in passengers. Absent otherwise. | 7 days | 3 groups |
| `mix` | map | The classes (by profile) of the trips started in the last 7 days, summed per hour so a restart and a later tick read the same, with their runs and mean reservation. Absent when empty. | recent legs | none |
| `runs` | trips | Trips started in the class. | recent legs | none |
| `reserved_memory_bytes` | bytes | Mean reserved memory of the class. (`reserved_cpu_millis` on a class is the mean reserved cpu, in millicpus.) | recent legs | none |
| `p95_peak_bytes` | bytes | p95 of the measured peak memory of the class. Absent under 20 measured runs: no measured figure is printed for a small class. | recent legs | 20 runs |
| `busy_bands` | list | Busy hours (10 busy minutes or more) grouped by their median running count: one band per count, with the number of hours and the wait of the passengers accepted in them. Absent when empty. | 7 days | none |
| `hours` | hours | Busy hours in the band. A band under 6 hours prints this count and no percentiles. | 7 days | 6 hours for percentiles |
| `wait_ms` | ms | Accepted to first start of the passengers accepted in the band's hours, as a spread. | 7 days | 6 hours, then 5 samples for a p50 and 20 for a p95 |
| `buses` | map | Per bus, one point for each point of the series: reserved and measured levels, partial where the tick did not sample that bus. | window | none |

## Reserved names

These name things that do not exist yet. They are written down so later issues use these names and no others. The issue that brings each is in the last column.

| field | unit | definition | window | floor | brought by |
|---|---|---|---|---|---|
| `expected_run_ms` | ms | Class mean run time over 7 days, frozen at submit. The column exists since journal version 102; the coordinator writes it at submit from the class mean, and leaves it empty under 20 samples. | 7 days | 20 samples | P4 (#981) |
| `offered_cpu_s` | cpu-seconds | Reserved cpu times expected_run_ms, summed over accepted passengers. | rate window | 20 events | P10 (#989) |
| `finished_cpu_s` | cpu-seconds | Reserved cpu times expected_run_ms, summed over finished passengers, the same size as offered_cpu_s. | rate window | 20 events | P10 (#989) |
| `unsized` | passengers | Accepted with no expected_run_ms. | rate window | none | P10 (#989) |
| `size_error` | ratio | Measured over expected cpu-seconds, median of the window. | window | 5 samples | P10 (#989) |
