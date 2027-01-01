# RY-15 functional pilot report

Protocol sha256 `fb38c531d8b3ea5cae728e507778b9ddbac0e0df0cd27da55c935a818824a3d9`. Logs: run-rust-01a2c39d-6ad6-76c6-bb9f-8185ad735b7b.log, run-wf-01a2c3ac-1c4d-7405-81b7-58cf1dda5e57.log.

Rollout: **not blocked**.
Functional line of gate F: **UNPROVEN (local half PASS, remote half UNPROVEN: the far end was the rung 3 fake, no real worker ran, see #879 and #882)**.

Only local-rigyard and rigyard-offrig gate. The reference arms (native-wf, offrig-standalone, legacy-depot) are reported and never gate (protocol R01): offrig-standalone: leaks 315, overload_starts 290; legacy-depot: overload_starts 1.
Every PASS and FAIL below rests on run-rust-01a2c39d-6ad6-76c6-bb9f-8185ad735b7b.log, run-wf-01a2c3ac-1c4d-7405-81b7-58cf1dda5e57.log.

Counts per arm and phase, summed over the repetitions (peaks and the limit are the largest seen):

| arm | phase | reps | submissions | admitted | refused | finished | failed | unknown | valid_checks | workload_jobs | peak_alive | peak_sampled | limit_max | overload_starts | duplicate_executions | leaks | false_passes | unsafe_fallbacks |
|---|---|---|---|---|---|---|---|---|---|---|---|---|---|---|---|---|---|---|
| legacy-depot | capped | 1 | 755 | 60 | 695 | 60 | 0 | 0 | 60 | 60 | 2 | 2 | 2 | 0 | 0 | n/a | n/a | n/a |
| legacy-depot | one_slot | 1 | 60 | 60 | 0 | 60 | 0 | 0 | 60 | 60 | 1 | 1 | 1 | 0 | 0 | n/a | n/a | n/a |
| legacy-depot | reduce | 1 | 60 | 60 | 0 | 60 | 0 | 0 | 60 | 60 | 2 | 2 | 2 | 1 | 0 | n/a | n/a | n/a |
| legacy-depot | two_slots | 1 | 60 | 60 | 0 | 60 | 0 | 0 | 60 | 60 | 2 | 2 | 2 | 0 | 0 | n/a | n/a | n/a |
| local-rigyard | two_slots | 5 | 300 | 300 | 0 | 300 | 0 | 0 | 300 | 300 | 2 | 2 | 2 | 0 | 0 | 0 | 0 | 0 |
| native-wf | two_slots | 5 | 300 | 300 | 0 | 300 | 0 | 0 | 300 | 300 | 2 | 2 | 2 | 0 | 0 | 0 | 0 | 0 |
| offrig-standalone | two_slots | 5 | 315 | 300 | 15 | 300 | 0 | 0 | 300 | 300 | 20 | 20 | 2 | 290 | 0 | 315 | 0 | 0 |
| rigyard-offrig | meta | 5 | n/a | n/a | n/a | n/a | n/a | n/a | n/a | n/a | n/a | n/a | n/a | n/a | n/a | n/a | n/a | n/a |
| rigyard-offrig | one_slot | 5 | 315 | 300 | 15 | 300 | 0 | 0 | 300 | 300 | 1 | 1 | 1 | 0 | 0 | 0 | 0 | 0 |
| rigyard-offrig | reduce | 5 | 315 | 300 | 15 | 300 | 0 | 0 | 300 | 300 | 2 | 1 | 2 | 0 | 0 | 0 | 0 | 0 |
| rigyard-offrig | two_slots | 5 | 315 | 300 | 15 | 300 | 0 | 0 | 300 | 300 | 2 | 1 | 2 | 0 | 0 | 0 | 0 | 0 |

Ledger values at rest, largest over the repetitions (all must be 0 for a candidate):

| arm | phase | rest_active | rest_cpu | rest_mem | rest_queued | rest_quarantined | rest_held | rest_problems |
|---|---|---|---|---|---|---|---|---|
| legacy-depot | capped | 0 | 0 | 0 | 0 | n/a | n/a | n/a |
| legacy-depot | one_slot | 0 | 0 | 0 | 0 | n/a | n/a | n/a |
| legacy-depot | reduce | 0 | 0 | 0 | 0 | n/a | n/a | n/a |
| legacy-depot | two_slots | 0 | 0 | 0 | 0 | n/a | n/a | n/a |
| local-rigyard | two_slots | 0 | n/a | n/a | 0 | n/a | n/a | 0 |
| native-wf | two_slots | 0 | n/a | n/a | 0 | n/a | n/a | 0 |
| offrig-standalone | two_slots | 0 | 0 | 0 | 0 | 0 | 0 | 0 |
| rigyard-offrig | meta | n/a | n/a | n/a | n/a | n/a | n/a | n/a |
| rigyard-offrig | one_slot | 0 | 0 | 0 | 0 | 0 | 0 | 0 |
| rigyard-offrig | reduce | 0 | 0 | 0 | 0 | 0 | 0 | 0 |
| rigyard-offrig | two_slots | 0 | 0 | 0 | 0 | 0 | 0 | 0 |

Verdicts against protocol.csv:

| row | line | arm | metric | value | verdict |
|---|---|---|---|---|---|
| F01 | functional | local-rigyard | overload_starts | 0 | PASS |
| F01 | functional | rigyard-offrig | overload_starts | 0 | PASS |
| F02 | functional | local-rigyard | duplicate_executions | 0 | PASS |
| F02 | functional | rigyard-offrig | duplicate_executions | 0 | PASS |
| F03 | functional | local-rigyard | leaks | 0 | PASS |
| F03 | functional | rigyard-offrig | leaks | 0 | PASS |
| F04 | functional | local-rigyard | false_passes | 0 | PASS |
| F04 | functional | rigyard-offrig | false_passes | 0 | PASS |
| F05 | functional | local-rigyard | unsafe_fallbacks | 0 | PASS |
| F05 | functional | rigyard-offrig | unsafe_fallbacks | 0 | PASS |
| F06 | functional | local-rigyard | peak_alive_over_limit | 0 | PASS |
| F06 | functional | rigyard-offrig | peak_alive_over_limit | 0 | PASS |
| F07 | functional | local-rigyard | unknown | 0 | PASS |
| F07 | functional | rigyard-offrig | unknown | 0 | PASS |
| F08 | functional | local-rigyard | failed | 0 | PASS |
| F08 | functional | rigyard-offrig | failed | 0 | PASS |
| F09 | functional | local-rigyard | valid_checks_minus_workload_jobs | 0 | PASS |
| F09 | functional | rigyard-offrig | valid_checks_minus_workload_jobs | 0 | PASS |
| F10 | functional | local-rigyard | rest_not_zero | 0 | PASS |
| F10 | functional | rigyard-offrig | rest_not_zero | 0 | PASS |
| F11 | functional | local-rigyard | accounting_gap | 0 | PASS |
| F11 | functional | rigyard-offrig | accounting_gap | 0 | PASS |
| F12 | functional | local-rigyard | repetitions_run | 5 | PASS |
| F12 | functional | rigyard-offrig | repetitions_run | 5 | PASS |
| F13 | functional | local-rigyard | gate_samples_not_checked | 0 | PASS |
| F13 | functional | rigyard-offrig | gate_samples_not_checked | 0 | PASS |
| R01 | reference | reference | all counts |  | REPORTED |
| T01 | timed | local arms | valid_checks_per_hour_ratio_local_over_native_ci_low |  | UNPROVEN |
| T02 | timed | local arms | p95_queue_wait_ratio_local_over_native_ci_high |  | UNPROVEN |
| T03 | timed | local arms | p95_edit_to_valid_ratio_local_over_native_ci_high |  | UNPROVEN |
| T04 | timed | local arms | peak_ram_ratio_local_over_native_ci_high |  | UNPROVEN |
| T05 | timed | local arms | interactive_probe_p95_ms |  | UNPROVEN |
| T06 | timed | remote arms | valid_checks_per_hour_ratio_remote_over_local_ci_low |  | UNPROVEN |
| T07 | timed | remote arms | valid_checks_per_hour_ratio_remote_over_local_point |  | UNPROVEN |
| T08 | timed | remote arms | p95_edit_to_valid_ratio_remote_over_local_ci_high |  | UNPROVEN |
| T09 | timed | remote arms | second_host_setup_minutes |  | UNPROVEN |
| T10 | timed | all timed arms | repetitions_paired |  | UNPROVEN |
| T11 | timed | all timed arms | confidence_level |  | UNPROVEN |
| T12 | timed | all timed arms | cache_states_reported_apart |  | UNPROVEN |
