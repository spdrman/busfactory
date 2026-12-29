# RY-18: gaps I found while planning

Found by reading, not by running. Nothing here is a new issue: it is folded into this change.

## A bypass leaves no record

### What was expected
A bypass rate from the journal: jobs that went through Rigyard against commands that were run directly.

### What actually happened
INSPECTED at `e52deb1e0456de38cd324c68a4cb2be01e01d111`: the shim decides to run the real command before it opens the state ([route.rs L421-L427](https://github.com/spdrman/busfactory/blob/e52deb1e0456de38cd324c68a4cb2be01e01d111/crates/busfactory-rigyard-cli/src/route.rs#L421-L427)), and the RY-13 test `the_bypass_variable_runs_the_command_directly_and_touches_no_state_865` shows no journal file is created. A command that matches no route takes the same exit, so a bypass and a command that was never routed look the same: nothing.

### Proposed solution
M12 is self-reported (survey Q3, in buckets) next to a weekly `rigyard route status` snapshot, and the decision rules read it as a bucket, never as an exact rate. Nothing is changed in the shim.

### Alternatives
A counter written by the shim on bypass would give an exact number, but it changes the shim and the "touches no state" promise, so it is a candidate for later and only if the buckets leave a decision open. Comparing shell history with the journal would be exact enough but reads what people typed, which the privacy rules do not allow.

## Peak memory and wait reasons are not receipt fields

### What was expected
The evidence for predictive scheduling (requested against used memory, wait minutes by reason) to be readable from the journal.

### What actually happened
INSPECTED: the receipt carries `outcome.oom` and the limits as applied, not a peak, and the delivery list in [schema.md](../ry-04/schema.md) has no wait-by-reason field. The ledger's events use a logical tick (`events (tick, kind, subject, detail)` in the admission crate), and a queued reason is computed when status is read. UNKNOWN: whether anything keeps the reason with wall-clock minutes. The RY-06 sampler reports resident memory per run, but I did not find it written into the receipt.

### Proposed solution
A small per-minute sampler on each host that records reason codes and a memory figure per attempt, with the privacy rules of [privacy.md](privacy.md). PROPOSED, not written. Until it exists M15 and M16 stay not recorded and C1 and C3 cannot reach their thresholds.

### Alternatives
Adding the peak and the reason to the receipt (a minor schema bump under the RY-04 compatibility rule) would be cleaner, but it is new capture work and the issue asks for none before there is evidence. Dropping C1 for lack of data would be honest too, but then the study could never speak for it.
