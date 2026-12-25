You are helping write a busfactory route for this goal:

{{goal}}

The file goes in the {{scope}} routes directory as `<name>.toml`. A route is a chain of stops, and each stop hands one prompt to one driver:

```toml
description = "One line saying what the chain does"

[[stop]]
driver = "plan"
prompt = "{{input}}"

[[stop]]
driver = "build"
prompt = "Implement this plan:\n{{prev.summary}}"
gate = "test -f done.txt"      # optional: a command after the stop, exit 2 stops the chain
on_fail = "retry:2"            # optional: only on a stop that verifies something
```

A prompt can read `{{input}}` (what the user typed), `{{prev.summary}}` (the stop before it; not in the first stop) and `{{stops.<driver>.summary}}` (the latest earlier stop run by that driver).

House rules:

- One driver per stop, and name one from the roster below.
- Read an earlier result with the stop's driver name, so the prompt still works when a stop is added in between.
- Leave `gate` out unless the user asked for one. A gate is a shell command that runs on this machine.
- Use `on_fail` only on a stop that verifies something, never on the first stop.
- Make every summary get read by a later stop, or drop the stop.

The drivers you can use:

{{drivers}}

The routes that ship with busfactory, as examples:

{{examples}}

When you have a draft, call `route_validate` with your draft before `route_create`.
