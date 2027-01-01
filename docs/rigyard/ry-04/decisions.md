# RY-04: decisions of the review panel

The panel (release manager, scheduler engineer, security reviewer, product voice, skeptic for irreversible actions, evidence auditor, developer-experience lead, upstream maintainer, SRE, estimator) ran as one review before any code, per the EPIC. Consensus, with what it gave up:

| | Decision | Alternatives | Disagreement |
|---|---|---|---|
| D1 | New crate and new SQLite file, import behind a feature that reads raw SQL | adapt store.rs (drags Swarm linkage in, risks Depot's journal); append-only log (hand-rolled crash safety) | the SRE wanted the import in its own crate, the majority kept a feature gate |
| D2 | Seven classes plus an end-evidence field, bare ambiguous codes are unknown, a collision guard after a confirmed launch | trust reserved codes bare; an `interrupted` class | the skeptic wanted 124 as infrastructure_failed, product won because the command's result is a fact |
| D3 | major.minor, tolerant reader inside a major, strict golden files | deny_unknown_fields everywhere; one integer version | security wanted a strict reader for signed receipts, settled on strict goldens only |
| D4 | An open attempt at reload gets receipt revision 1 unknown (crash_recovery), the job is held until a resolve with evidence appends a higher revision, each revision carries the previous digest | auto-probe at reload; a timeout that turns unknown into failed | the DX lead worries about held jobs piling up, so there is a held-jobs query |
| D5 | Canonical JSON, integers only, sha256 digest, a signature envelope this ticket only carries | canonical CBOR; an HMAC now | the auditor wants signing in scope soon, since a digest proves integrity and not origin |
| D6 | Read-only import of baseline 100, idempotent, imported jobs never dispatchable | no import; import events | the estimator thinks the import is a third of the ticket |

Two small differences between what the panel said and what I built, both mine: the attempt phase is called `closed` and not `ended`, because a held attempt is closed in the journal without anyone knowing the process ended; and the facts about the started container sit on the attempt (written at launch confirmation) and are copied into each receipt, so a receipt stands alone for the attestation. Open for later, from the panel: signing and verification (D5), the 124 class and the 126/127 split (D2), an automatic resolve probe (D4), baselines above 100 (D6), and the shape of the host-wide limit counter once RY-05 starts (D1).
