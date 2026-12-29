# Moving from the Depot to Rigyard

Read this first: **you do not have to move, and today you should not move work that needs more than one machine.** The decision in [decision.md](decision.md) is to defer the Swarm retirement. `busfactory depot` keeps working exactly as before, nothing is removed, and no old name warns yet. This page is for trying Rigyard next to the Depot on one Linux machine, and for knowing what the move will be when it comes.

What Rigyard does today, and where: one local Linux host, tested on one depot passenger (see [RY-14's list](../ry-14/supported.md)). It has no fleet, no images, no cache keys, no parcels and no profiles. [parity.csv](parity.csv) has the full list with a verdict per workflow.

The tests behind this page are in `crates/busfactory-rigyard-cli/tests/migration_869.rs`. They read this file: every Depot action below has to be named, every Rigyard word has to answer, and the three command blocks are run as written.

## Before you try it

1. Keep using the Depot for everything that goes to the fleet.
2. Pick one Linux machine. macOS is not supported by Rigyard today.
3. Set `RIGYARD_HOME` to one folder and use the same value everywhere on that machine. Without it the CLI and the Wave Factory adapter keep two ledgers (gap G01 of RY-14).
4. Do not run Rigyard jobs and Depot passengers on the same machine at the same time and expect them to share its capacity. They do not know of each other.

## Your first job

<!-- rehearsed:first-job -->
```sh
rigyard hosts probe
rigyard hosts limit local --slots 2
rigyard run -- true
rigyard list
rigyard queue
rigyard report
rigyard audit
```

`hosts probe` records this machine as the host `local`, `hosts limit` says how many jobs may run at once, and `run` waits for a slot, runs the command and exits with its code. `rigyard doctor` tells you what is missing if one of them fails.

## What each Depot command becomes

| Depot | Rigyard | Status | Why |
|---|---|---|---|
| `busfactory depot serve` | nothing | dropped | there is no coordinator: every client process drives its own job against the shared journal and ledger |
| `busfactory depot run` | `rigyard run` | carried | same words; output and exit code of the command pass through |
| `busfactory depot submit` | `rigyard submit` | carried | prints the job id and starts a detached driver unless --no-driver is given |
| `busfactory depot passengers` | `rigyard list` | carried | old name still answers with one stderr line |
| `busfactory depot status` | `rigyard status` | carried | one job; with no id the same view as queue |
| `busfactory depot wait` | `rigyard wait` | carried | exit code of the job; 232 when it gave up first |
| `busfactory depot logs` | `rigyard logs` | carried | combined stdout and stderr of the latest attempt |
| `busfactory depot parcels` | nothing | dropped | luggage and parcel blobs are not carried over (RY-16 import map); receipts list artifacts |
| `busfactory depot cancel` | `rigyard cancel` | carried | a queued job leaves the queue; a running job gets TERM through the launcher |
| `busfactory depot retry` | `rigyard retry` | carried | always a new job; an unknown earlier outcome needs --acknowledge-unknown |
| `busfactory depot buses` | `rigyard hosts` | carried | old name still answers with one stderr line |
| `busfactory depot reload` | nothing | dropped | no daemon holds configuration; every process reads it when it starts |
| `busfactory depot restart` | nothing | dropped | no daemon to restart |
| `busfactory depot bus` | nothing | dropped | Swarm bus roster; RY-01 map retires the code behind it until RY-17 |
| `busfactory depot yard` | nothing | dropped | Swarm maintenance yard; RY-01 map retires the code behind it until RY-17 |
| `busfactory depot cache` | nothing | dropped | Swarm build cache bookkeeping; RY-01 map retires the code behind it until RY-17 |
| `busfactory depot state` | nothing | deferred | the state is two SQLite files in one directory; a move command needs its own verified procedure (RY-08) |
| `busfactory depot guard` | nothing | dropped | Swarm guard service; RY-01 map retires the code behind it until RY-17 |
| `busfactory depot audit` | `rigyard audit` | carried | ledger events in order |
| `busfactory depot queue` | `rigyard queue` | carried | waiting and running jobs with the reason for each wait; and the hosts |
| `busfactory depot report` | `rigyard report` | carried | counts of jobs; attempts; receipts; held attempts and outcomes |
| `busfactory depot config` | nothing | deferred | Rigyard reads environment variables only so far; a config file is a later piece (RY-16 stage S3) |
| `busfactory depot lab-host` | nothing | dropped | Swarm lab host; RY-01 map retires the code behind it until RY-17 |
| `busfactory depot backup-drill` | nothing | deferred | backup and restore of the two state files needs its own tested procedure (RY-08 rollback) |
| `busfactory depot backup-restore` | nothing | deferred | backup and restore of the two state files needs its own tested procedure (RY-08 rollback) |
| `busfactory depot backup-status` | nothing | deferred | backup and restore of the two state files needs its own tested procedure (RY-08 rollback) |
| `busfactory depot failover` | nothing | dropped | one coordinator host does not exist here; so there is nothing to fail over |
| `busfactory depot tune` | `rigyard hosts limit` | carried | slots and headroom of a host through the ledger |
| `busfactory depot disk-probe` | nothing | dropped | Swarm disk probe; RY-01 map retires the code behind it until RY-17 |
| `busfactory depot probe` | `rigyard hosts probe` | carried | new code: it probes this machine; not a Swarm bus |

New in Rigyard, with no Depot word before it:

| Rigyard | What it is |
|---|---|
| `rigyard doctor` | checks state; launcher; the command word on PATH; competing wrappers and the routing |
| `rigyard route install` | opt-in routing; nothing is installed without this command |
| `rigyard route uninstall` | restores every file it touched byte for byte |
| `rigyard route status` | what is installed and whether the files still match |
| `rigyard mcp` | the MCP server on stdio |
| `rigyard tui` | the status screen |

A dropped or deferred word is not an alias: `rigyard serve` and the others end with exit code 220 and the usage text. `rigyard passengers` and `rigyard buses` still answer, with one line on stderr that names the new word.

## What each flag of `busfactory depot run` becomes

| Depot flag | Rigyard | Row in the parity table |
|---|---|---|
| `--cpu`, `--memory` | `--cpus`, `--memory` | W05 |
| `--priority`, `--queue-timeout` | the same words; the queue timeout is in seconds | W04 |
| `--timeout` | `--timeout` in seconds | W01 |
| `--idempotency-key`, `--project` | the same words | W01 |
| `--cwd` | none: the job runs in the folder you start it from | W01 |
| `--workspace`, `--extra-workspace` | none: a local job runs in place | W13 |
| `--profile`, `--class` | none: pass the numbers | W06 |
| `--disk` | none | W07 |
| `--platform`, `--require` | `--host` pins a job to one host alias; there are no labels on the command line | W09, W10 |
| `--gpus` | none | W11 |
| `--image` | none: the host's own toolchain | W12 |
| `--env` | none | W14 |
| `--parcel`, `--require-parcel` | none: the files stay where the job ran | W15 |
| `--cache-key`, `--pr`, `--repo`, `--cache-reset` | none: the target folder of the worktree | W16 |
| `--retries`, `--retry-on` | none: `rigyard retry` by hand | W03 |
| `--register`, `--session`, `--driver` | `--client` records who asked | W18 |
| `--config`, `--coordinator` | none: `RIGYARD_HOME` and the other `RIGYARD_` variables | W28 |

If a script of yours passes a flag with "none" next to it, that script stays on the Depot.

## Routing builds through Rigyard, and taking it out again

Nothing is routed unless you ask. The install writes shims into a folder you name and touches a shell file only when you name the file.

<!-- rehearsed:try-routing -->
```sh
rigyard route install --shim-dir SHIM_DIR --command cargo --shell-rc SHELL_RC
rigyard route status
```

Going back puts every file back byte for byte:

<!-- rehearsed:go-back -->
```sh
rigyard route uninstall
rigyard route status
```

After that, the folder in `RIGYARD_HOME` holds the two state files and nothing else of Rigyard is active on the machine. The Depot was never touched by any of this.

## History

Finished work in the Depot journal can be read into a separate Rigyard archive: jobs, attempts and receipts, never queued or running work, parcels, luggage, the roster or the caches ([import map](../ry-16/journal-import-map.csv)). The import reads a copy of a stopped coordinator's journal and never writes it.

There is **no `rigyard` command for this yet.** The call is `Journal::import_depot` in the journal crate, and it has only been run from tests, against journals the fixtures built. Until the command exists, leave the history where it is. The Depot keeps reading its own journal.

## When Swarm is retired one day

That is [runbook.md](runbook.md): drain, settle, stop, copy, import, verify, and the way back. It has been rehearsed against a fixture fleet only, and it is not scheduled.
