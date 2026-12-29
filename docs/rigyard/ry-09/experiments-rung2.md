# RY-09 rung 2: a real Offrig client and a real worker

Job `01a2c0b0-1ac3-7262-bf13-ec321ea14e2b` (profile build, `bash docs/rigyard/ry-09/scripts/rung2.sh`), raw log in `evidence/rung2-depot-01a2c0b0-1ac3-7262-bf13-ec321ea14e2b.log`. Offrig v0.11.3 (`37fc3e412b4085fe1c1d673aaec9d5f329b06637`) built from source in the passenger, which compiles in no telemetry keys; I also set `OFFRIG_NO_TELEMETRY`, `DO_NOT_TRACK` and `OFFRIG_NO_UPDATE_NOTIFIER`, and the job printed `Telemetry: disabled (do_not_track)` and `Compile-time keys: posthog=false, sentry=false`. No release binary was run, nothing about the owner or his machines left the passenger.

What this rung is and is not: the hidden `offrig _loopback --worker offrigd -- CMD` starts a real client and a real `offrigd` in one passenger. It is the only real worker the depot can host today (rung 1 needs a container engine and a peer, see #885). There is no SSH, no network, no container, and the client and the command share one process table. The script drives the processes by hand (kill, stop, term). The Rigyard wrapper and store are not in the loop, because the guard refuses `_loopback` on purpose. So this rung gives facts about Offrig, and rung 3 gives the behaviour of my code.

The probe is the PROPOSED one: scan `/proc/*/environ` for `RIGYARD_ATTEMPT_ID=<marker>` and end with `RIGYARD-PROBE-COMPLETE`. It worked here, same user, same process namespace.

| id | injection | what I saw | what it says |
|---|---|---|---|
| A | client SIGKILLed while the command runs | the marked command was gone within 1 s, no token | a client death kills the remote command (INSPECTED in `runner.rs` and `worker.rs`, now TESTED for a loopback worker) |
| B | client SIGKILLed right after the command wrote its token | token written once, command gone, the client never reported | a lost acknowledgment is real: the side effect happened and nobody was told. Only a probe plus a rule against a second attempt keeps the token single |
| C | client SIGTERM while the command runs | client exit 143, command gone at once | a stop through the client ends the command |
| D | the command ignores TERM and HUP, client SIGTERM, then SIGKILL | client was gone within 2 s, the command was gone, no token | a command that ignores the stop does not survive a dead client here, so the "stop ignored" case of the simulator (E5) is not reproduced on this worker |
| E | worker frozen (SIGSTOP) for 4 s, then resumed | client exit 0, token once | a stalled worker is not a partition; this is not a network test |
| F | worker SIGKILLed while the command runs | client exit 125, two marked processes right after, none 8 s later, token written once | the command outlived its worker and finished its side effect. This is the case that makes "unknown" the right answer after a worker or transport loss |
| G | client SIGTERM, command wants 3 s to wind down | client exit 143 at once, no token even 4 s later | the stop is not graceful: the command is cut before its own wind-down |

Token file at the end: 3 lines, 3 distinct, no duplicate.

What is still UNPROVEN: a real network partition and the SSH transport (the master process that outlives a run, the 45 s silent-drop window), a worker in a container, the unreachable-rig probe over ssh, and any run with the wrapper in the loop.
