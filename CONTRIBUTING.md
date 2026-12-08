# Contributing

## Setup

- Rust 1.89 for the workspace (`rust-toolchain.toml`, also the MSRV). The desktop host crate in
  `desktop/src-tauri` is outside the workspace with its own lockfile and uses 1.90.
- Everything builds with `--locked`. [docs/BUILD.md](docs/BUILD.md) says which dependencies run code at
  build time; add a row there when you add one, and don't run a bare `cargo update`.
- Desktop and shared UI: Node, `npm ci`, and build `shared-ui` before anything in `desktop`.
- `git config core.hooksPath .githooks`.

## Tests

[docs/TESTING.md](docs/TESTING.md) for the Rust layers, [docs/desktop/TESTING.md](docs/desktop/TESTING.md)
for the desktop. Tests need no account, key or network: models are the scripted fake and vendor CLIs are
stand-ins. A change runs the tests it adds or touches; the full suites run before a release.

A bug fix starts with a test that fails for the reason in the report.

## Changes

- Every pull request closes an issue (`Closes #N`).
- Add to `CHANGELOG.md` under `[Unreleased]` what a user would notice. A release takes that section as its notes.
- Record a contested choice in [docs/DECISIONS.md](docs/DECISIONS.md) and what you left out in
  [docs/DEFERRED.md](docs/DEFERRED.md).
- `rustfmt` is a ratchet: a clean file stays clean, a new file is clean.
- Colour pairs meet WCAG AA in both themes, with the measured ratios in the pull request.
- Desktop work: [docs/desktop/ARCHITECTURE.md](docs/desktop/ARCHITECTURE.md). The webview gets no new
  ability without a named command and a test of the boundary.
- Releases: [docs/RELEASE.md](docs/RELEASE.md).
