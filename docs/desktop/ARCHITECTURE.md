# Desktop architecture, event schema and shared UI

## Layers

```
desktop/src            React + TypeScript. Presents, never reads a file or starts a program
   | Tauri IPC         ten commands, each granted by name (SECURITY-317.md)
desktop/src-tauri      thin host: commands/<area>.rs, one file per area
crates/busfactory-bridge    typed Request/Reply, cursors, bounds, text cleaning
crates/busfactory-trace     the event store and the projections the TUI also renders
crates/busfactory-core      workflows, scheduler, journal, extensions host
```

One Rust core, two frontends. A number or a label that the TUI and the desktop both show is computed
once in Rust, and TypeScript does not reword it. The app starts runs by launching the `busfactory`
command, so a run does not depend on the window staying open. The rest of the system is in
[spec/02-architecture.md](../spec/02-architecture.md).

## Event schema

The record is `TraceEvent` in `crates/busfactory-trace/src/lib.rs`, schema version 2, one JSON object a
line, appended and never rewritten, redacted before it is written. The fields and kinds are described
in [spec/14-evidence-trace.md](../spec/14-evidence-trace.md).

- Order is the uuid v7 `event_id`. `position` is for display.
- `visibility` says how much of an event was seen: observed, correlated, inferred, unavailable.
- A vendor event that cannot be mapped is a `trace_warning` naming its native type, not a guess.

## The bridge contract

The UI sends one of a closed set of commands and gets a reply built from the projections. A subscriber
holds a cursor, and each batch names the cursor it continues from, so a lost batch shows as a gap. The
TypeScript types are generated into `crates/busfactory-bridge/bindings/`, and `contract_306` fails when they
drift from the Rust. A new command is appended to the enum, granted by name in
`capabilities/default.json` and `build.rs` if it is a new host command, and covered by `clean_317` if
its reply carries text from outside.

## Shared UI strategy

`shared-ui/` holds `@sharedui/design-tokens` and `@sharedui/react-primitives`: domain neutral, MIT,
versioned with semver on their own, with their own licence gate. The desktop imports them by package
name. A component goes there only when it knows nothing about runs, providers or a backend; everything
else stays in `desktop/src`. The rules for changing them are in [shared-ui/README.md](../../shared-ui/README.md).
