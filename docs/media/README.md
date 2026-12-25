# The README demo

`busfactory-depot.gif` is about twenty seconds of the Depot screen (`busfactory depot` with no action). It is made, not captured by hand, and it never touches a real fleet.

* `tools/depot-demo/server.py` is a small stand-in for the coordinator, Python standard library only, on 127.0.0.1 and a free port. It answers the `/v1` routes the screen reads (`buses`, `passengers`, a passenger's `logs` and `parcels`), checks the `depot-protocol: 3` header, and follows a scripted timeline kept in `tools/depot-demo/scenario.py`: six made-up buses (atlas, birch, cedar, dune, ember, fern) on amd64 and arm64, made-up projects, one passenger that arrives, boards and finishes, one that fails.
* `tools/depot-demo/record.py` starts that server, writes a throwaway config and token under a temporary `$HOME`, points `DEPOT_CONFIG` at it and runs the real binary in a pseudo-terminal at 118x32. The keys come from `tools/depot-demo/keys.json`, each one at a time or after a piece of text has shown up. Before it writes anything it lists the sockets of the client and refuses to go on unless the only peer is the stand-in.
* `tools/depot-demo/render.py` replays the recording through a terminal emulator and draws every distinct screen with DejaVu Sans Mono, 80 ms steps, one shared 48 colour palette.
* `tools/depot-demo/make.sh <binary> [out.gif]` does both inside one throw-away `debian:trixie-slim` container (linux/arm64, 1 CPU, 1 GiB), so nothing is installed on the machine that runs it. The binary has to be a linux arm64 build, for example the one the fleet's arm64 image builds.

`tools/record-demo.sh gif <binary>` is the same with the output path and a length and size check (`tools/demo-gif-check.py`, 20 seconds, at most 2 MB). The pixels depend on the font version the image's Debian ships.

What it shows, second by second: the fleet at work (0 to 2), a new passenger joining the boarding queue and getting a bus (2 to 6), its output streaming while it runs and ending green (6 to 14), its parcel (14 to 15), the buses with one failed passenger in the table (15 to 16), and the bus panel with its load (16 to 18).

## The dashboard stream

`demo/script.ron` is a script for the fake provider: a lead plans, the instructor and navigator speak, three drivers report. `tools/record-demo.sh msgs` runs it with the real engine (`busfactory run --record`, throwaway `$HOME`, no network, no keychain) and keeps the message stream as `demo/msgs.jsonl`. `busfactory demo` (hidden subcommand) plays that stream into the real dashboard on a virtual clock: 30 Hz ticks, a typed prompt, text a few characters per tick, two mouse gestures. It is 98x40, the `recording` theme, one frame every 100 ms. It reads no config, clock, tty size or network, so two plays are identical (`crates/busfactory/tests/demo.rs`).

Run the `msgs` stage in a build container, never on a host:

```sh
CARGO_TARGET_DIR=/tmp/target tools/record-demo.sh msgs
```

## A GIF of any TUI change

`tools/tui-gif.sh` is a renderer for a recording that is not the demo (#539). `tools/tui-gif.sh rec out.cast 98 40 -- busfactory` records a command with asciinema (not installed by the script), and `tools/tui-gif.sh gif out.cast out.gif` renders any asciicast, from `rec`, from asciinema or from `tools/demo-cast.py`, with a pinned `agg`. It belongs in a build container, and `agg` is the x86_64 release, so on an arm64 machine it runs on an amd64 host.

## The rataflow path

The centre column of the dashboard is drawn through rataflow. `BUSFACTORY_FEATURES` goes straight to `cargo build --features` in `tools/record-demo.sh`, for any feature you want in the `msgs` stage. The two plays of `busfactory demo` have to agree byte for byte, which is what keeps the drawing deterministic.
