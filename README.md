![busfactory — AI driver orchestration](assets/busfactory-logo.svg)

A terminal app for running AI drivers with sub-drivers, an instructor and continuity across sessions. Rust, ratatui, rataflow, crossterm.

![The Depot screen in a 20 second session: six buses on amd64 and arm64 carry passengers, a new passenger joins the boarding queue and gets a bus, its output streams in and ends green with a parcel, another passenger has failed, and the last scene is a bus with its load](docs/media/busfactory-depot.gif)

That is the Depot screen (`busfactory depot` with no action), run against a small stand-in for the coordinator with made-up buses and projects, so no real fleet is touched: six buses carry passengers on amd64 and arm64, a new passenger joins the boarding queue and gets a bus, I open it and follow its output until it ends green with a parcel, one other passenger has failed, and the last scene is a bus with its load. The recording is made by a script, see [docs/media/README.md](docs/media/README.md).

What it does, in one paragraph: a lead driver talks to you and assigns to sub-drivers defined as Markdown files with YAML frontmatter (project or user scope, tool allow-lists, model per driver, background or foreground, resumable). An instructor reads the whole session and speaks only at checkpoints. A navigator answers small decisions with a cheap model and escalates the uncertain ones. Logbooks, transfers and memory carry state from one session to the next... compound, don't compact. Twenty-four provider presets (Anthropic, OpenAI, Gemini, Claude on Bedrock and Vertex, Groq, Ollama and the rest, see [docs/CAPABILITIES.md](docs/CAPABILITIES.md)) and three ways to connect: pick a preset, write a `[[provider]]` for a server the presets do not know, or log in with OAuth where a vendor publishes a login for third-party applications. Several accounts per provider, an optional fallback to the next account when one runs out of quota before the first token, and credentials in the OS keychain. Coming from an earlier release? 0.4.1 renamed tables, folders, commands and variables and reads nothing under the old names, so an old config does not load as it was: [docs/MIGRATION.md](docs/MIGRATION.md) has a section called To 0.4.1 to follow one place at a time. The whole application state is one Causl graph, so every event is one atomic commit, the commit log is the audit trail, and a snapshot is the session save.

The spec is at [docs/SPEC.md](docs/SPEC.md) and the contested decisions are in [docs/DECISIONS.md](docs/DECISIONS.md).

## Install

Releases are built for macOS (arm64, x86_64), Linux (x86_64 musl and glibc, aarch64) and Windows (x86_64). Every installer checks the SHA-256 of the archive against the release's `SHA256SUMS` before it unpacks anything.

macOS and Linux:

```sh
curl -fsSL https://raw.githubusercontent.com/spdrman/busfactory/main/install.sh | sh
```

Windows (PowerShell 5.1 or 7):

```powershell
irm https://raw.githubusercontent.com/spdrman/busfactory/main/install.ps1 | iex
```

Homebrew (macOS and Linux), this repository is the tap:

```sh
brew tap spdrman/busfactory https://github.com/spdrman/busfactory && brew install spdrman/busfactory/busfactory
```

What the installers do:

* `install.sh` puts the binary in `$HOME/.local/bin` (no `sudo`). On Linux x86_64 it installs the musl build, which runs on any distro; `--gnu` asks for the glibc build, and aarch64 only has the glibc one. It uses `curl` or `wget`, and if `cosign` is on your `PATH` it also verifies the signature bundle (otherwise it says it skipped that). It never edits a shell startup file unless you pass `--modify-path`, and prints the `export PATH=...` line when the directory is not on your `PATH`.
* `install.ps1` puts `busfactory.exe` in `%LOCALAPPDATA%\Programs\busfactory\bin` and adds that directory to your user `PATH`. It checks the SHA-256 only (no cosign step). There is no arm64 build, so on Windows on Arm it installs the x86_64 one.
* Both read the same knobs: `BUSFACTORY_VERSION` (for example `0.1.0`, default the latest release), `BUSFACTORY_INSTALL_DIR`, and `BUSFACTORY_NO_MODIFY_PATH=1`.

```sh
# a specific version, somewhere else
curl -fsSL https://raw.githubusercontent.com/spdrman/busfactory/main/install.sh | BUSFACTORY_VERSION=0.1.0 BUSFACTORY_INSTALL_DIR=/opt/busfactory/bin sh
```

### First checks

```sh
busfactory version    # the release tag and the commit it was built from
busfactory doctor     # the install and the config: keychain backend, config files, anything off
```

With no account configured, `busfactory` starts on the built-in fake provider. Add a real one with `busfactory account add`, see [docs/PROVIDERS.md](docs/PROVIDERS.md).

### Author routes from an MCP client

`busfactory mcp` is an MCP server, so an editor or chat app can read your routes and check a draft. Three lines of config in the client:

```json
{"command": "busfactory", "args": ["mcp"]}
```

By default it is read-only: it lists and explains routes, validates a draft against your real drivers, shows what a route would do for an input without calling a model, and serves the route schema and an authoring prompt. `--allow write` adds creating and updating routes (a gate needs `--allow gates` as well), and `--allow run` adds starting, watching and cancelling runs under the tightest settings busfactory has. A client that can be asked (MCP elicitation) is asked to retype the route name before a create, an update or a run; `--confirm never` turns that off for scripts. The server speaks stdio, or loopback HTTP with a bearer token when you pass `--http 127.0.0.1:<port>`. Setup for a few clients, the tool list and what the server logs are in [docs/MCP.md](docs/MCP.md). A Claude Code plugin in `integrations/claude-code/busfactory` loads it in any session (`claude plugin marketplace add`, then `claude plugin install busfactory@busfactory`, see [docs/MCP.md](docs/MCP.md#claude-code-plugin)).

### Upgrade

Run the installer again (it replaces the binary in place), or `brew upgrade busfactory`.

### Uninstall

```sh
curl -fsSL https://raw.githubusercontent.com/spdrman/busfactory/main/install.sh | sh -s -- --uninstall
brew uninstall busfactory && brew untap spdrman/busfactory
```

On Windows, run the script as a script block with `-Uninstall`:

```powershell
& ([scriptblock]::Create((irm https://raw.githubusercontent.com/spdrman/busfactory/main/install.ps1))) -Uninstall
```

That removes the binary (and the `PATH` entry on Windows). Your config, session data and keychain entries stay: remove the accounts with `busfactory account remove <name>` first if you want them gone.

### Manual download and verification

Each release has `busfactory-<target>.tar.gz` (`.zip` on Windows), `SHA256SUMS`, `busfactory.cdx.json` (the SBOM), and a `.sigstore.json` bundle next to every file. Targets: `aarch64-apple-darwin`, `x86_64-apple-darwin`, `x86_64-unknown-linux-musl`, `x86_64-unknown-linux-gnu`, `aarch64-unknown-linux-gnu`, `x86_64-pc-windows-msvc`.

```sh
sha256sum -c --ignore-missing SHA256SUMS      # shasum -a 256 -c on macOS
cosign verify-blob --bundle busfactory-<target>.tar.gz.sigstore.json \
  --certificate-identity https://github.com/spdrman/busfactory/.github/workflows/release.yml@refs/heads/release \
  --certificate-oidc-issuer https://token.actions.githubusercontent.com \
  busfactory-<target>.tar.gz
tar -xzf busfactory-<target>.tar.gz && ./busfactory-<target>/busfactory version
```

### Build from source

You need the Rust version in [rust-toolchain.toml](rust-toolchain.toml) (1.89, the MSRV), which `rustup` picks up by itself.

```sh
git clone https://github.com/spdrman/busfactory && cd busfactory
cargo build --release --locked
target/release/busfactory version
```

### What is not proven

* No real provider has been exercised end to end: the tests and the demo run on the fake provider, and the live provider run is a separate nightly job.
* No live run against Gemini, Bedrock or Vertex has happened in CI. Those adapters are proven against recorded cassettes and a scripted server, the OAuth flows against a fake authorization server, and the Vertex token path against a stand-in for `gcloud`. The OpenRouter login in particular has not been tried against openrouter.ai from a release build.
* The capability columns for a preset are its adapter's default for a model its table says nothing about. A row of the catalog can differ, and a provider can change a model under me, so `docs/CAPABILITIES.md` is what busfactory assumes, not what the vendor guarantees.
* Windows is unverified. The binary is built, but nobody has run it on a Windows machine yet (see [docs/RELEASE.md](docs/RELEASE.md)), and the `PATH` change in `install.ps1` is the part the container tests could not exercise.
* The release pipeline and the installers have only run against fake releases in containers until the first real release is cut.
* Only the Linux and macOS terminals I own have been tried by eye; the rest of the checklist in [docs/RELEASE.md](docs/RELEASE.md) is open.

## Desktop app (preview)

An unsigned desktop app for Linux and macOS that designs routes, runs them, and shows what the drivers did. [What works and what doesn't](docs/desktop/STATUS.md), [install](docs/desktop/INSTALL.md), [architecture](docs/desktop/ARCHITECTURE.md), [troubleshooting](docs/desktop/TROUBLESHOOTING.md), and [CONTRIBUTING.md](CONTRIBUTING.md) if you want to change something.

## Inside a session

Everything below is typed in the prompt line of the dashboard. `/` and then `Tab` lists what is on offer right now, and a command that cannot run says why in a notice (`/retry` on a run that did not fail, `/resume` on one that is still going, `/route new` and `/review` once the lead has finished, since they hand their call to the lead). The table is generated from the command registry, the one place a command is declared, so it cannot drift from `/help` or from the spec (a test fails with the diff when it does).

<!-- busfactory:commands:start -->
| Command | Arguments | What it does | Asks first |
|---|---|---|---|
| `/fork` | `<task>` | fork the lead with a new task | no |
| `/assign` | `<driver> <assignment>` | start a background shift of a driver | no |
| `/compact` |  | compact the lead's context | no |
| `/clear` |  | clear the session log (asks first) | yes, before it clears |
| `/transfer` |  | write a transfer | no |
| `/logbook` | `<section> <text>` | add text to a logbook section | no |
| `/model` | `[@target] [ref]` | pick a model from the connected accounts, or set one by name | no |
| `/instructor` | `<ref\|off>` | change the instructor's model, or turn it off | no |
| `/navigator` | `<ref\|off>` | change the navigator's model, or turn it off | no |
| `/route` | `new [--write] <goal> \| edit <name> <change> \| list \| show <name> \| save <name> [--user] [--force] \| run <name> <input>` | draft (new, edit), list, show, save and run routes (/route <name> <input> runs one too) | `new --write` and `edit` ask in the permission modal before each save |
| `/drivers` |  | the drivers screen | no |
| `/accounts` |  | the accounts screen | no |
| `/help` |  | the key map (type / to list the commands) | no |
| `/fix` | `<input>` | shorthand for /route fix | no |
| `/build` | `<input>` | shorthand for /route build | no |
| `/review` | `<input>` | shorthand for /route review | no |
| `/explore` | `<input>` | shorthand for /route explore | no |
| `/status` | `[@target]` | a shift's numbers, or a seat's (@instructor, @navigator) | no |
| `/cost` | `[@target]` | the session's cost per run, or one target's status | no |
| `/log` | `[@target]` | open the shift's transcript | no |
| `/cancel` | `[@target]` | cancel the shift (asks first on the lead) | on the lead, yes |
| `/retry` | `[@target]` | retry a failed or partial shift | no |
| `/message` | `@target <text>` | send a message to a shift | no |
| `/resume` | `[@target] [text]` | resume a finished shift with a message | no |
| `/background` | `[@target]` | move the shift's wait to the background | no |
| `/login` | `[provider]` | add an account: pick a provider, name it, type the key | no |
| `/logout` | `<account>` | remove an account and its key (asks first) | yes, before it removes the key |
| `/quit` |  | quit | no |
| `/exit` |  | quit (same as /quit) | no |
| `/q` |  | quit (same as /quit) | no |
| `/runs` | `[inspect <run> [<node>] \| replay <run>]` | recorded runs of an external CLI: the list, one run's graph and timeline, a node's inspector, the offline replay | no |
| `/sessions` |  | the Claude Code sessions open in other terminals (read-only) | no |
| `/tap` | `<session>` | watch one open Claude Code session: its graph, timeline and plan; no control in this phase | no |
| `/depot` |  | the depot fleet: buses, seat reservations and the boarding queue | no |
| `/tool` | `add\|list\|remove\|allow <tool>` | add, list, remove or allow a CLI tool such as tea for the next runs, no restart | no |
| `/mcp` | `allow <cap> [client] \| deny <cap> [client] \| status \| save \| lock \| unlock` | what MCP clients may do, at the keyboard only (a client cannot send it) | no |
| `/telemetry` |  | net-new files and dirs per host: retain, dry run, delete | no |
<!-- busfactory:commands:end -->

The ones that act on a shift take an optional `@target` first: `@lead`, `@instructor` or `@navigator`, a driver name for its newest shift (`@grep`), or a prefix of a shift id. With no target they act on the focused card, and on the lead when no card is focused.

Three short flows...

**Connect an account and pick a model.** `/login` opens the list of providers; pick one, name the account, and type the key into the masked field (it is never typed on the line: `/login anthropic sk-...` is refused and kept out of the history). The key is checked off the UI loop, and the new account works at once, with no restart. Then `/model` opens the picker with what your accounts serve, their context window, prices and capabilities; `Enter` sets the lead. `/model haiku` does the same by name, and either way the change takes effect from the next request and lasts for the session.

**Act on one driver.** `/status @grep` opens that shift's numbers (model, account, turns, tokens, cost, elapsed). `/cancel @grep` stops it at once, where the same on the lead asks first. `/model @grep haiku` moves just that shift to another model, again from its next request.

**Build a route and run it.** `/route new review a PR and leave a summary` has the built-in `route-author` driver draft one, read-only, checked against the drivers you actually have. `/route save pr-review` writes the latest valid draft to `.busfactory/routes/pr-review.toml` (`--user` puts it in your config directory, `--force` replaces a file that exists), and `/route run pr-review the diff of my branch` runs it. If you want the author to save for you, `/route new --write ...` (and `/route edit <name> <change>`) lets it, one run at a time, and every save asks in the permission modal first with no "always".

## depot

`busfactory depot` queues builds and tests on a fleet of your own machines (Docker Swarm), from your uncommitted worktree, and gives you the output, the exit code and the files back. It's a preview: I've only run it on a two node lab. Start at [docs/depot/INSTALL.md](docs/depot/INSTALL.md); [docs/depot/ACCEPTANCE.md](docs/depot/ACCEPTANCE.md) says what's been checked and what hasn't. The transit words used here (Bus, Passenger, Route, Journey and the rest) are explained in [docs/LEXICON.md](docs/LEXICON.md).

## Layout

```
crates/busfactory                      the binary
crates/busfactory-core                 engine: definitions, runs, tools, hooks, continuity
crates/busfactory-graph                Causl contract, mini engine, causl-engine-core host
crates/busfactory-provider             Provider trait, accounts, fake provider
crates/busfactory-provider-anthropic
crates/busfactory-provider-openai      OpenAI, Kimi/Moonshot and OpenAI-compatible dialects
crates/busfactory-provider-gemini      Google's native Gemini API
crates/busfactory-tui                  ratatui widgets and view model
crates/busfactory-testkit
crates/busfactory-depot-core            depot: contracts, passenger states, luggage
crates/busfactory-depot                 depot: coordinator, API, Swarm backend, CLI
crates/busfactory-depot-runner          depot: what runs inside a passenger container
```

## Licence

MIT, see [LICENSE](LICENSE).
