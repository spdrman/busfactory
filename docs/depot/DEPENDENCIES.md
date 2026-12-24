# depot dependencies and MSRV (#411)

depot follows the workspace: Rust 1.89, `deny.toml` as it is, one `Cargo.lock`. I declared everything the later depot issues need in one go, so the lockfile moves here and not in each of them.

## Crates

| Crate | Holds | Network and async runtime |
|---|---|---|
| `busfactory-depot-core` | types, lifecycle, config, `Backend` and `DepotClient` traits and their fakes, snapshot and runner report shapes | none |
| `busfactory-depot` | CLI, and later the coordinator, store, Swarm backend and HTTP client | yes |
| `busfactory-depot-runner` | the `depot-runner` binary in worker images | yes |

The crates keep the `busfactory-` prefix like the rest of the repo. There is no `depot` executable.

`busfactory-tui` and `busfactory-mcp` depend on `busfactory-depot-core` only. The workspace tests ban a network stack under both, so the screen and the MCP tools get a `DepotClient` handed to them.

## What is new in the lockfile

`bollard` 0.22 (with `bollard-stubs`, `hyper-named-pipe`, `hyperlocal`), `tar` (with `xattr`), and `rcgen` 0.13 for TLS tests only (with `pem`, `yasna`), plus `wasm-streams` from reqwest's `stream` feature. `rcgen` stays on 0.13 because that is what resolves for 1.89 here. Everything else was already locked: `rusqlite`, `hyper`, `reqwest`, `rustls`, `tokio-rustls`, `ignore`, `zstd`, `sha2`, `uuid`, `schemars`, `rmcp`.

I resolved with `CARGO_RESOLVER_INCOMPATIBLE_RUST_VERSIONS=fallback`, so only versions that declare 1.89 or lower were picked, and no existing entry moved.

## Choices

- HTTP is `hyper` 1 (server) and `reqwest` 0.12 (client), the stack the repo has. No `axum`.
- SQLite is `rusqlite` with the bundled library, as in `busfactory-core`. No `sqlx`.
- TLS is rustls with ring (docs/BUILD.md). No OpenSSL.
- No `insta`: screen snapshots follow the repo's `tests/snapshots/*.txt`.
