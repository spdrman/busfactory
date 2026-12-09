# Desktop app: what works, what is partial, what is experimental

As of 0.3.0 (#318). The desktop app is an unsigned preview. "Works" below means a test or a container
run showed it on Linux with recordings and stand-ins. It does not mean it was tried on your machine or
against a signed-in provider.

Nothing is verified on macOS. The check in [VERIFY-MACOS.md](VERIFY-MACOS.md) was waived on 2026-12-08
and not run: the app has never been built or opened on a Mac, and WKWebView behaviour and timings are
unknown.

## Works (Linux, fixtures)

| Area | Evidence |
|---|---|
| Workflow designer: open, edit, review the diff, save, import and export | `author-313` and `exit-gate-313` specs, `designer_309` |
| Start, watch, approve, cancel and reopen a run | `exit-gate-313`, and `exit_gate_313` in the real shell with a stand-in Codex CLI |
| Live graph, timeline, transcript, metrics | specs of #310, #311 and #313; numbers in [PERF-316.md](PERF-316.md) |
| Recorded replay and run comparison | `replay-313`, [D-314](../DECISIONS.md) |
| `.deb` install, start and removal on Ubuntu 22.04, 24.04, Debian 12 | [SECURITY-317.md](SECURITY-317.md), "Install tests" |
| The Ratatui TUI reads a run the way the desktop does | `tui_desktop_parity_313` |

## Partial

- **Controls.** Cancel only reaches runs this app started. No deny, no retry, kept worktrees are listed and not reviewed.
- **Diagnostics.** Suggestions and their evidence are shown. Nothing proposes or applies a diff, or runs a candidate.
- **Replay and compare.** Provenance and evaluation rows read "missing", because nothing writes those files beside a trace yet.
- **Retries, artifacts.** The trace records no retry, and nothing produces an artifact event yet.
- **Policies** are read only.

The full list per feature is in [DEFERRED.md](../DEFERRED.md).

## Experimental provider support

| Provider CLI | State |
|---|---|
| Claude Code | extension checked on 2.1.311 only |
| Codex | extension checked on 0.167.0 only; tapping in is watch only |
| Gemini, Kimi, Copilot, Cursor, Qwen | unverified, built from documentation or source with synthetic fixtures |
| OpenRouter | an API adapter in Rust, tried offline only |

[COMPATIBILITY.md](../COMPATIBILITY.md) has the versions and the terminals.

## Limits of what you are shown

- **Trace visibility differs per provider.** A CLI reports what it chooses to. Events carry
  `observed`, `correlated`, `inferred` or `unavailable`, and an agent or a thought the CLI never
  reported does not appear. Private reasoning is left out of what the app shows.
- **Cost and usage are incomplete.** Numbers carry `reported`, `derived`, `estimated` or `unknown`.
  Many runs have no cost at all, and `unknown` is not zero. Don't use these numbers as a bill.
- **Policy restrictions.** busfactory never reads, stores or reuses a vendor's token, and you sign in
  with the vendor's own command. Bundling a vendor CLI, hosting one for others and commercial release
  are blocked; whether a claude.ai subscription sign-in may be advertised is undecided
  ([terms record](../spikes/A1.1-claude-code/terms-gate.md)).
- **Security.** Every confirmation in the app is one the page sends; there is no native dialog
  ([SECURITY-317.md](SECURITY-317.md), D6).
- **Speed.** Measured under Xvfb with software rendering, nothing in WKWebView.
