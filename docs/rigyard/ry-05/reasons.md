# RY-05: every wait and refusal, and the test that produces it

The machine readable table is [reasons.csv](reasons.csv) (code, template, test file, test). A test checks that the CSV lists exactly the codes of the `Reason` and `Constraint` enums, that each row names a test that exists, and the enums are matched exhaustively so a new variant breaks the build until it is listed. The exact strings below are asserted by those tests, all through the ledger.

A wait is never a refusal: **blocked** means the host cannot be judged right now, **wait** means the request fits an empty host but not this one, and a **refusal** means it can never fit under the limits in force.

| Kind | Code | What a person reads | Test |
|---|---|---|---|
| blocked | `never_probed` | no probe from ghost yet, so its capacity is unknown | `never_probed_alias_waits_with_its_name_857` |
| blocked | `no_host` | no host has reported a probe yet | `no_host_at_all_waits_857` |
| blocked | `probe_stale` | the last probe is 61 ticks old and the limit is 60, so nothing new starts until a fresh one arrives | `a_stale_probe_blocks_new_reservations_and_a_fresh_one_resumes_857` |
| blocked | `probe_failed` | the last probe failed at tick 5 (connection refused), so nothing new starts until one succeeds | `a_failed_probe_is_a_reason_and_a_success_clears_it_857` |
| wait | `paused` | the slot limit is 0, so the host is paused | `a_slot_limit_of_zero_pauses_instead_of_refusing_857` |
| wait | `slots_full` | waiting for a slot, 2 of 2 in use | `slots_full_reads_as_a_count_857` |
| wait | `slots_over_limit` | the limit is 1 and 2 slots are in use, so nothing new starts until fewer than 1 run | `slots_over_limit_reads_as_a_count_857` |
| wait | `cpu_busy` | waiting for 4 CPUs, 2 CPUs free after headroom | `cpu_busy_reads_as_a_count_857` |
| wait | `memory_busy` | waiting for 6 GiB, 2 GiB free after headroom | `a_wait_for_memory_reads_the_way_a_person_would_say_it_857` |
| wait | `gpus_busy` | waiting for 1 GPU, 0 GPUs free | `gpus_busy_reads_as_a_count_857` |
| wait | `device_busy` | waiting for device gpu0, held by (the reservation that holds it) | `an_exclusive_device_is_held_by_one_job_at_a_time_857` |
| wait | `held_for_aged` | holding for job (id), which has waited 10 ticks and takes the next free capacity | `an_aged_job_that_waits_for_capacity_closes_the_host_to_the_rest_857` |
| refusal | `exceeds_slots` | host mars: needs 3 slots and the limit is 2 | `exceeds_slots_is_refused_857` |
| refusal | `exceeds_cpu` | host mars: needs 8 CPUs, the host allows 7 CPUs after headroom | `exceeds_cpu_is_refused_857` |
| refusal | `exceeds_memory` | host mars: needs 13 GiB, the host allows 12 GiB after headroom | `exceeds_memory_is_refused_at_once_with_the_numbers_857` |
| refusal | `exceeds_gpus` | host mars: needs 2 GPUs, the host has 1 GPU | `exceeds_gpus_is_refused_857` |
| refusal | `device_missing` | host mars: needs device gpu1, which the host does not have | `a_missing_device_is_refused_by_name_857` |
| refusal | `label_missing` | host mars: needs the label bench, which the host does not carry | `a_missing_label_is_refused_by_name_857` |

Which one wins when several apply: a failed probe, then a stale one (blocked); then every failed constraint is listed (refusal, in the order label, device, GPUs, slots, CPU, memory); then the first busy reason in the order paused or over the limit or full, CPU, memory, GPUs, device, with "held for an aged job" ahead of all of them while a host is closed. A job with no host named is refused only when every known host refuses it, and otherwise waits with the first busy reason (or the first blocked one when no host can be judged).
