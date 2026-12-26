# OpenTelemetry export (A3.2, #292)

The local trace stays the source of truth and works with nothing else running. Export is a copy, and it is off until you give it a destination.

## What gets sent

`busfactory_trace::otel::to_otlp(events, revisions, redactor)` turns a trace into an OTLP/JSON traces request: a `busfactory.route.run` span, one `busfactory.attempt` per attempt, then `busfactory.driver`, `busfactory.delegation` and `busfactory.tool` spans hung under the thing that spawned them (a child driver under its delegation, a tool under its driver). Names are fixed strings; tool name, driver role and provider extension are attributes (model and version labels are not sent yet, see DEFERRED). Route decisions, approvals, artifacts, usage, gaps and warnings are events on the attempt span. Message chunks are not exported.

The trace id is the route run id and span ids are derived from it, so exporting twice gives the same ids. Usage carries `busfactory.usage.<name>`, `.unit`, `.quality` (`reported`, `derived`, `estimated`, `unknown`) and `.source`; an unknown value is sent with no number. Prompt and route revision ids go on the resource (`busfactory.prompt_revision`, `busfactory.route_revision`), never the prompt text. Every string goes through the redactor first.

A live CLI (#800) gets its own rows through `busfactory_trace::otel_cli::to_otlp(journey, route, rows, redactor)`: one `busfactory.route.run` span for the Journey and one `busfactory.cli` span per CLI under it, with the stop, the attempt, the state (`starting`, `idle`, `working`, `waiting`, `ended`), whether a person is needed, the stall label and the last failure as attributes. Tokens keep `busfactory.usage.<name>` with the quality `derived` (they are summed from the CLI's own transcript) and the cost is `busfactory.usage.cost_usd` with the quality `estimated`. A number that is not known is sent with no value and the quality `unknown`, never as a zero. The prompt, the screen and the account are not sent. A CLI that has not ended is marked `busfactory.complete=false`.

`Completeness` says what is thin before you export: unfinished spans (also marked `busfactory.complete=false`), end events with no start, drivers naming a parent that is not in the trace, attempts with no usage.

## Turning it on

`busfactory_otel::Destination { endpoint, headers, timeout }` is the opt-in. With `None`, nothing connects, and `export` itself reads no variable. The live journeys of #800 (below) fill the destination from the standard variables; once a destination is set, reqwest's proxy variables apply to it. `busfactory_otel::export` runs the request on a worker thread and waits at most the timeout, so a caller that must not wait puts it on its own thread; a refused connection, a hung collector or a 5xx comes back as `Outcome::Failed` and goes nowhere near the run. The first export builds the TLS client (system roots) inside that timeout, so give the first call a generous one. Redirects are not followed.

Exported traces can contain file paths, driver names and anything a tool name carries, even without payload capture. Redaction is best effort for unregistered secrets.

## Live journeys (#800)

A journey of live CLIs sends its spans, and nothing else in busfactory sends any yet (the route spans above are still only built).

It is off. It turns on only when the person who starts busfactory sets `OTEL_EXPORTER_OTLP_ENDPOINT` in the environment of that process, and `OTEL_EXPORTER_OTLP_HEADERS` for credentials (`name=value` pairs, comma separated, values percent-decoded, at most 16 and 4 KiB). The endpoint is the base address, busfactory adds `/v1/traces` (the OTLP/HTTP JSON path). Nothing in a project can set either: not a route file, not `.busfactory/`, not a `.env`, so a cloned repo cannot turn the export on or choose where it goes. There is no config file key for it yet. The variables are not handed to the live CLIs.

The address has to be `https`, or `http` to this machine (`localhost`, `127.0.0.0/8`, `::1`). Anything else, an address with a user name or password in it, or a header that is not valid turns the export off with one line in the log (`OTLP export is off: ...`) that names the variable and never quotes its value. Credentials go in the headers, which are never logged. Redirects are not followed. The timeout is 3 seconds for each request.

A journey is sent once, when it ends (completed, failed, cancelled or interrupted), as one trace: one `busfactory.route.run` span and one `busfactory.cli` span for every CLI of every stop, all under the journey's id. When busfactory itself quits, a journey that is still going is sent as it stands, with `busfactory.complete=false` on the CLIs that had not ended. A journey killed with SIGKILL sends nothing.

The export runs on its own thread behind a queue of 16 bodies. A full queue drops the new body (one log line, `OTLP export is behind, spans are dropped`), a refused connection, a hung receiver or a 5xx costs one log line (`OTLP export failed, the run goes on: ...`) and the next success arms the line again. None of it reaches the run: no exit code, no state, no wait. When busfactory ends it waits up to 5 seconds for what is queued and then goes, with one more line if something was left.

### Fields

Resource: `service.name` (always `busfactory`), `busfactory.redaction_version`.

`busfactory.route.run` span: `busfactory.journey_id`, `busfactory.route` (the route's name), start and end time.

`busfactory.cli` span, start and end time and the status (ok for exit 0, error for another exit or a signal) and:

* `busfactory.cli.id`, `busfactory.stop` (the stop's id), `busfactory.cli.attempt`
* `busfactory.cli.state` (`starting`, `idle`, `working`, `waiting`, `ended`), `busfactory.cli.wait` (`startup`, `permission`, `question`), `busfactory.cli.needs_person`, `busfactory.cli.stalled`
* `busfactory.cli.end` (`exited`, `signalled`, `stopped`, `lost`), `busfactory.cli.end_code`
* `busfactory.cli.failure`: the CLI's own failure label (`rate_limit`, say), cut to 160 characters, control, bidi and invisible characters dropped, every word that looks like a path replaced by `<path>`, then through the redactor
* `busfactory.usage.input_tokens`, `busfactory.usage.output_tokens`, `busfactory.usage.cache_read_tokens`, `busfactory.usage.cache_write_tokens` and the same four with `.quality` appended: `busfactory.usage.input_tokens.quality`, `busfactory.usage.output_tokens.quality`, `busfactory.usage.cache_read_tokens.quality`, `busfactory.usage.cache_write_tokens.quality` (`derived`, or `unknown` with no number)
* `busfactory.usage.cost_usd` and `busfactory.usage.cost_usd.quality` (`estimated`, or `unknown` with no number)
* `busfactory.complete`, `false` only, when the CLI had not ended

Not sent: the prompt and the task text, what a CLI answered, the screen, file contents, the project's path or the home folder, the account, tokens and keys, and the headers. Tests plant a secret in the prompt, the input, the header value, the failure text, the account and the home folder of a run and look for it in what the receiver got and in the log. A test also holds the list above against what the mapping can emit, and fails when a field is added to the code and not to this page. The route name, the stop ids and the failure label come from the route file and the CLI, so what a repo's author or a CLI puts there is sent.

## Checking against a local collector

```
docker run -d --name otelcol -p 4318:4318 -v $PWD/otelcol.yaml:/etc/otelcol/config.yaml otel/opentelemetry-collector:0.116.1
BUSFACTORY_OTLP_TEST_ENDPOINT=http://127.0.0.1:4318/v1/traces cargo test -p busfactory-otel -- --ignored
```

with `otelcol.yaml` receiving OTLP http and exporting to `debug` (detailed verbosity). The test is ignored in gates because it needs the collector. I ran it on 2026-11-25 against `otel/opentelemetry-collector:0.116.1` (default config, in its own container on a throw-away docker network): the collector accepted the body and its debug exporter logged the resource attributes and spans. Langfuse is still unrun.
