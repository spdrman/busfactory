# Lexicon

BusFactory talks in transit words. This page is the one place that says what each word means, where you run into it, and which look-alikes to keep apart. If a word in a command, a screen or a config file puzzles you, look here first.

There are two planes, and a word never crosses from one to the other.

The **Depot** runs builds, tests and other commands on machines you own. I hand it a command and my uncommitted tree, it finds a machine with room, runs the command there and gives me the output, the exit code and the files back.

**Routes** run drivers through stops. A Route says which drivers do what, in which order, with what checks in between. A Journey is one go along it.

Causl, the shared state underneath both, keeps its own words (see [Words that keep their own meaning](#words-that-keep-their-own-meaning)).

## The Depot plane

| Word | What it is | Where you meet it |
|---|---|---|
| Depot | The whole distributed-execution part of BusFactory: the service, the client, the queue, the fleet, dispatch and the storage | `busfactory depot <action>`, `/depot`, `docs/depot/`, `DEPOT_CONFIG`, `depot_*` MCP tools |
| Depot Coordinator | The server process that owns the state and talks to the Swarm | `busfactory depot serve`, `busfactory depot reload`, `busfactory depot restart` |
| Depot Client | The authenticated side you type into | `busfactory depot ...`, the `depot-protocol: 3` HTTP header |
| Fleet | The managed compute capacity, all the Buses together | `[fleet]` in the config, `/v1/buses`, fleet metrics |
| Bus | One compute machine in the fleet, an eligible Swarm node. It can run several Trips at once, as long as the seats allow | `busfactory depot buses`, `[buses.<name>]`, `depot_buses` |
| Control Station | The machine that hosts the control side. It can be kept out of placement | `busfactory depot bus role <bus> control` |
| Passenger | One logical unit of work: a command, an image, limits and what to bring back. It can have several Trips | `busfactory depot passengers`, `depot_passengers`, `/v1/passengers` |
| Passenger Manifest | The full description of a Passenger: command, image, limits, environment, project, luggage, expected parcels | the body of `busfactory depot submit`, the submit tool's input |
| Passenger Class | The grouping the tuning and the history use | `busfactory depot tune` |
| Ticket | The durable handle of one Passenger. It is not a credential | `ticket_id`, `busfactory depot status <ticket>` |
| Trip | One attempt to run a Passenger. A retry is a new Trip with its own id | `trip_id`, `busfactory depot retry <ticket>` |
| Onboard Runner | The small process that runs the command inside the container on the Bus | `depot-runner`, the `busfactory-depot-runner` crate |
| Boarding Queue | Passengers that are admitted and wait for room | `busfactory depot queue`, `depot_queue` |
| Dispatcher | Picks an eligible Bus for a Passenger and starts a Trip | the placement logic in the coordinator, the placement matrix in the TUI |
| Seat Reservation | The CPU, memory, GPU and disk set aside for a Trip. A "seat" is a vector of resources, not one CPU | `--cpu`, `--memory`, `--disk`, `--profile` |
| Capacity Profile | A named resource request, such as `build` or `unit-test` | `--profile`, the profiles in the depot config |
| Luggage | The immutable packed copy of your tree that rides along with a Passenger | `luggage_id`, the packing done by `busfactory depot submit` |
| Parcel | A file a Trip hands back, with its digest | `busfactory depot parcels list|fetch <ticket>`, `--parcel`, `--require-parcel`, `required_parcels` |
| Trip Report | What really happened: outcome, exit code, usage, errors | `busfactory depot status --json`, `depot_status` |
| Bus Guard | The small service on a Bus that holds back reserved room and reports host load | `busfactory depot guard update <bus>` |
| Bus Probe | A look at the actual load of a host, as opposed to what is reserved | `busfactory depot probe --bus <id>`, `depot_probe_hosts` |
| Dispatch Hold | Placement switched off on a Bus because of measured pressure | the buses view, `busfactory depot buses` |
| Retry Brake | The limit on automatic retries. A retry you ask for yourself is not braked | `busfactory depot retry`, the depot config |
| Maintenance Yard | Where a Bus waits, kept in the roster but out of placement | `busfactory depot yard maintain <bus>` |
| Bus Check-in, Check-out | Put a Bus in the roster, or take it out on purpose | `busfactory depot bus check-in <bus>`, `busfactory depot bus check-out <bus>` |
| Switchboard | The rules that decide whether a shell command runs here or goes to the Depot | `[[tools.depot_switchboard]]`, `[tools].depot_local`, `[tools].depot_timeout_secs` |
| Depot Cache | The saved build caches, per cache key | `busfactory depot cache ...` |
| Depot State | The journal, the stored files, backups and retention | `busfactory depot state move`, `busfactory depot backup-status`, `busfactory depot backup-drill` |
| Depot Audit | The durable trail of what the coordinator and the Buses did | `busfactory depot audit` |
| Depot Inspection | The health check | `busfactory doctor --depot` |
| Depot Setup | Installing, joining and probing machines | `depot_setup_plan`, `depot_setup_apply`, `depot_setup_verify` |

The states a Passenger moves through say exactly what is true, so I don't dress them up: `queued`, `pending_capacity`, `staging`, `submitted`, `starting`, `running`, `collecting`, `cancel_requested`, `cancelled`, `timed_out`, `unschedulable`, `outcome_unknown`, plus the terminal ones. A screen may say "waiting to board" for `queued`, but nothing is onboard before the Trip really starts. `outcome_unknown` is never read as success and is never retried by itself.

```mermaid
flowchart TD
    Driver[You or a driver] -->|submit| Client[Depot Client]
    Client -->|Passenger + Luggage| Coordinator[Depot Coordinator]
    Coordinator -->|Ticket| Client
    Coordinator --> Queue[Boarding Queue]
    Queue --> Dispatcher
    Dispatcher -->|Seat Reservation| Fleet
    Fleet --> BusA[Bus A]
    Fleet --> BusB[Bus B]
    BusA --> Trip1[Trip with Onboard Runner]
    BusB --> Trip2[Trip with Onboard Runner]
    Trip1 --> Parcels[Parcels + Trip Report]
    Trip2 --> Parcels
    Parcels --> Client
    Fleet <-->|check-out, maintain| Yard[Maintenance Yard]
```

A day in the life: I run `ticket=$(busfactory depot submit --profile build -- cargo build --release --locked)`. The Depot packs my tree as Luggage, admits a Passenger and gives me a Ticket. The Dispatcher reserves seats on a Bus and starts a Trip. The Onboard Runner runs the command and reports. `busfactory depot wait "$ticket"` and `busfactory depot parcels fetch "$ticket" --output ./out` bring the rest home.

## The Route plane

| Word | What it is | Where you meet it |
|---|---|---|
| Driver | An AI identity: a definition (a markdown file) plus a stable name. Drivers do the thinking and the editing. A Bus never does | `busfactory driver ...`, `--driver`, `--drivers`, `/drivers`, `drivers/`, `driver_list`, `driver_run` |
| Lead Driver | The driver you talk to and who hands out work | `@lead`, role `lead` |
| Sub-drivers | The drivers the lead assigns work to. The bottom bar counts them as `sub-drivers [running/total]`, next to `drivers [state]` for the group | the status bar, `/drivers`, `driver_list` |
| Driver Roster | The built-in, project and user driver definitions together | `/drivers`, `driver_list` |
| Instructor | The driver that reviews progress at checkpoints | `--instructor`, `/instructor`, `@instructor` |
| Navigator | The cheap model that answers routing questions and escalates when it isn't sure | `--navigator`, `/navigator`, `@navigator` |
| Junction | One question to the Navigator with a confidence. A direct decision is taken at once, an escalated one goes up | the junction box in the TUI |
| Shift | One run of one driver, with its parent and children | `shift_id`, `/status @name`, `ShiftStarted` |
| Assignment | The task you give a driver. `/assign <driver> <assignment>` starts a Shift for it | `/assign`, the `assign_driver` tool |
| Route | A reusable definition of stops and connections, written as a file | `busfactory route ...`, `/route`, `routes/`, `route_list`, `route_run` |
| Stop | One unit of a Route, done by a driver or a command | `stop_id`, `next_stop`, `stop_result` |
| Connection | A line from one Stop to another, plain or conditional | the `connection` key in a route file |
| Route Plan | The checked, compiled form of a Route, deterministic and hashed | `busfactory route plan`, `route_plan` |
| Route Scheduler | Decides which Stops may start now: dependencies, approvals, how many at once | inside the engine, shown in the journey view |
| Journey | One run of a Route from start to end | `journey_id`, `busfactory route resume`, `journey_resume` |
| Stop Attempt | One try at one Stop. A retry never overwrites an earlier one | the journey timeline |
| Leg | Optional word for walking one Connection during a Journey. Not a second kind of edge | prose only |
| Gate | A condition or a permission a Journey has to pass | `gate` entries in a route file |
| Approval | A person saying yes at a Gate | the permission modal |
| Route Bundle | A Route packed to share | `route_pack`, `route_install` |
| Live CLI | An interactive `claude` process in a terminal that busfactory owns, working on one Stop Attempt ([design](spec/live-clis.md)) | `live = true` on a stop, `cli` in the CLI journal |
| Journey Manifest | What is needed to reproduce a Journey | `route_manifest` |
| Timetable | A recurring schedule for starting a Route | `busfactory timetable ...`, `[[timetable]]`, `timetable_print` |
| Logbook | The continuity notes inside one session. It is not a raw log | `busfactory logbook ...`, `/logbook`, `logbooks/`, `logbook_show` |
| Transfer | A record that carries continuity from one session to the next | `busfactory transfer ...`, `/transfer`, `transfers/`, `transfer_create` |
| Driver Handoff | One driver passing work to another during a Shift. Not stored as a Transfer | the driver transfer record in a Shift |
| Session | One interactive BusFactory lifetime | `session_*` tools, `/sessions` |
| Recorded Run | A trace of an earlier run, of any kind, replayable offline | `/runs`, `recorded_runs_list` |
| Execution | The generic handle that `route_run` and `driver_run` both return | `execution_status`, `execution_cancel` |

```mermaid
flowchart LR
    Lead[Lead Driver] -->|/assign| D1[Driver: Shift]
    Lead --> Nav[Navigator]
    Lead --> Ins[Instructor]
    Nav -->|Junction Decision| Lead
    Ins -->|Checkpoint review| Lead
    subgraph Route
      S1[Stop A] -->|Connection| S2[Stop B]
      S2 -->|Connection, conditional| S3[Stop C]
      S2 -->|Gate| S4[Stop D]
    end
    Sched[Route Scheduler] --> Route
    Route -->|one go| J[Journey]
    J --> Log[Logbook]
    Log --> T[Transfer to next session]
```

## Pairs people mix up

**Route Scheduler, Dispatcher, Navigator, Switchboard.** Four words, four roles, no overlap.

| | Decides | Between | Plane |
|---|---|---|---|
| Route Scheduler | which Stop starts next | Stops of one Journey | Route |
| Dispatcher | which Bus a Passenger boards | Buses of the Fleet | Depot |
| Navigator | which way a fuzzy question goes, and when to escalate | answers, by confidence | Route |
| Switchboard | whether a shell command runs here or in the Depot | local machine or Depot | between the two |

The Switchboard is the only one that touches both planes: a driver's shell command comes in, a rule matches, and the command becomes a Passenger. First match wins, an explicit local pattern stays local, and an unsafe compound command is refused rather than split.

**Shift, Trip, Journey.** Three lifetimes.

| | Is one run of | Id | Plane |
|---|---|---|---|
| Shift | a driver | `shift_id` | Route |
| Journey | a Route | `journey_id` | Route |
| Trip | a Passenger on a Bus | `trip_id` | Depot |

A Journey holds Shifts (a Stop done by a driver is one). A Shift can submit Passengers to the Depot, and each Passenger gets Trips. None of the three stands in for another, and a Session is a fourth, longer lifetime that holds all of them.

**Parcel against the output of a Stop.** A Parcel is a file the Depot brings back from a Trip, checked by digest. What a Stop produces is its result inside the Journey. A Stop can run a command through the Depot and use the Parcels that come back, but the two are stored and named apart.

**Transfer against Connection.** A Connection is an edge inside a Route, between two Stops, and it lives in the file that defines the Route. A Transfer is a continuity record between two sessions. They share no code and no file. A Driver Handoff is a third thing: work passing between drivers inside one Shift tree.

**Luggage against a state snapshot.** Luggage is your packed tree riding with a Passenger. A Causl snapshot is saved graph state. They have nothing to do with each other.

## Words that keep their own meaning

These belong to other programs, and BusFactory uses them as those programs do.

- **Docker and Swarm:** node, worker, manager, service, task, swarm, image, container. A Bus is a Swarm worker node seen from our side, and the docs say "Docker worker node" when the Swarm itself is meant. A Swarm service is a service whatever Passenger it carries.
- **git:** worktree, branch, and git's own snapshot. Luggage is packed from a worktree, which stays a worktree.
- **Causl:** node, commit, snapshot, replay. Commits and replay keep their meaning in both planes.
- **MCP and JSON-RPC:** tool, resource, prompt, client, server. The generic tools (`tool_add`, `session_*`, `skill_*`, `account_*`, `memory_*`, `config_*`, `extension_*`, `capability_*`, `doctor`, `version`) keep their names.
- **Other programs' files and hooks:** `.claude/agents`, hook event names such as `Stop` and `SubagentStop`, and the flags of the programs I call. I read these and never rename them.
- **GitHub Actions:** its jobs, steps and artifacts, and cargo's artifacts.
- **Our own products and seats:** Jev, `swarm_model`, Seat, and the context `/fork`. `/fork` splits a context. A Junction is a Navigator question. They are unrelated.
- **Plain English:** run as a verb, a keyboard shift, a thread worker, an async task, a retry of an HTTP call, a connection pool.

## Naming rules for contributors

1. If the thing is in this page, use this page's word. In code, in JSON keys, database columns, URL paths, event names, file names, docs and UI, all the same word, in snake_case where the surface wants it.
2. One word, one thing. Don't give a Trip a second name, and don't call a Bus a Driver. If you think you need a new word, add it to this page in the same change.
3. Keep the planes apart. Depot words (Bus, Passenger, Ticket, Trip, Parcel, Luggage) never describe a driver, a Route or a Journey, and the other way round.
4. Don't use the generic words of the trade for our own concepts. If you mean ours, write ours. If you mean Docker's, GitHub Actions' or another program's, say so in the sentence.
5. Say what a thing does before you make it cute. A name must never hide security, failure, a resource limit or a cancel. `check-out` means no new Passengers on that Bus, and it does not claim the Bus is empty while Trips are still running.
6. Pick the ordinary verb when it is clearer: `run`, `submit`, `wait`, `cancel`, `retry`, `status`, `logs`. The CLI is `busfactory <plane word> <action>`, flags are kebab-case, MCP tools are `<thing>_<action>`, events are a noun plus a past-tense outcome (`TripStarted`, `JourneyFinished`).
7. A new type, newtype or helper has to earn its place. If it only forwards, write the call where it is used.
8. Don't add aliases or second spellings. A name has one form, everywhere.
9. When you are unsure whether a hit is ours or another program's, ask which program defines the word. If it is not us, leave it alone.
