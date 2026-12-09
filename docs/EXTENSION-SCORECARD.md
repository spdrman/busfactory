# Extension conformance scorecard

Status as of 2026-11-22. `unverified` means the CLI was never installed or run: the manifest and
the fixtures come from the vendor's public documentation as I read it, and the fixtures are
synthetic. The fixture checks run offline in `crates/busfactory-extension/tests/extensions_a31.rs`.

| Extension id | CLI | Status | Fixture conformance | Tool ids | Crash and cancel | Login status | Usage report | Host policy |
|---|---|---|---|---|---|---|---|---|
| `org.devshell.busfactory.kimi-cli` | `kimi` | unverified | pass | pass | pass | unsupported | unsupported | allowlisted |
| `org.devshell.busfactory.copilot-cli` | `copilot` | unverified | pass | pass | pass | unsupported | unsupported | needs `extra_official_clis`, denylist only |
| `org.devshell.busfactory.cursor-cli` | `cursor-agent` | unverified | pass | pass | pass | declared (`status`, unverified) | unsupported | needs `extra_official_clis`, denylist only |
| `org.devshell.busfactory.qwen-cli` | `qwen` | unverified | pass | pass | pass | unsupported | reported | needs `extra_official_clis`, denylist only |
| `org.devshell.busfactory.gemini-cli` | `gemini` | unverified | pass | pass | pass | unsupported | reported | allowlisted |

The xAI/Grok and DeepSeek rows are in `docs/PROVIDER-FEASIBILITY.md`, both `disabled` (a first-party CLI with a headless surface exists for each, terms and login unread).

Host policy: `sandbox::OFFICIAL_CLIS` lists only claude, codex, gemini and kimi. `copilot`, `cursor-agent` and `qwen` are refused with `NotOfficial` until the user adds them to `extra_official_clis`, and `flags.rs` has no flag list for them, so only the denylist checks their arguments. That is deferred, see `docs/DEFERRED.md`.

Not covered yet, and why: the install, login-state and launch tests against a real CLI, the
negative-event tests against a recorded failure (the crash fixture only ends a stream early), and
the policy gate per platform. None of the four CLIs was available, so those wait for someone who
has them. See `docs/DEFERRED.md`.
