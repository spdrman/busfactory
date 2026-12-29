use busfactory_rigyard_journal::schema::OutcomeClass;
use busfactory_rigyard_journal::{Error, Journal};

use crate::bundle::Bundle;
use crate::facts::Facts;

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Rejection {
    BundleTampered,
    UnsupportedSchema {
        found: String,
    },
    RunNotFinished,
    RunFailed {
        exit: Option<i32>,
    },
    RunDirty,
    InputChanged,
    WorktreeDirty,
    PolicyChanged,
    StepListChanged {
        missing: Vec<String>,
        extra: Vec<String>,
    },
    StepMissing {
        step: String,
    },
    ToolchainChanged,
    NotLatestRun {
        latest: String,
    },
    ReceiptMissing {
        step: String,
    },
    ReceiptTampered {
        step: String,
    },
    ReceiptRevised {
        step: String,
        bound: u32,
        latest: u32,
    },
    ReceiptInputMismatch {
        step: String,
    },
    AttemptSuperseded {
        step: String,
        latest: u32,
    },
    StepNotSucceeded {
        step: String,
        class: String,
    },
    StepWarnings {
        step: String,
        warnings: u32,
    },
    StepHeld {
        step: String,
    },
}

impl Rejection {
    pub fn code(&self) -> &'static str {
        match self {
            Self::BundleTampered => "bundle_tampered",
            Self::UnsupportedSchema { .. } => "unsupported_schema",
            Self::RunNotFinished => "run_not_finished",
            Self::RunFailed { .. } => "run_failed",
            Self::RunDirty => "run_dirty",
            Self::InputChanged => "input_changed",
            Self::WorktreeDirty => "worktree_dirty",
            Self::PolicyChanged => "policy_changed",
            Self::StepListChanged { .. } => "step_list_changed",
            Self::StepMissing { .. } => "step_missing",
            Self::ToolchainChanged => "toolchain_changed",
            Self::NotLatestRun { .. } => "not_latest_run",
            Self::ReceiptMissing { .. } => "receipt_missing",
            Self::ReceiptTampered { .. } => "receipt_tampered",
            Self::ReceiptRevised { .. } => "receipt_revised",
            Self::ReceiptInputMismatch { .. } => "receipt_input_mismatch",
            Self::AttemptSuperseded { .. } => "attempt_superseded",
            Self::StepNotSucceeded { .. } => "step_not_succeeded",
            Self::StepWarnings { .. } => "step_warnings",
            Self::StepHeld { .. } => "step_held",
        }
    }

    pub fn text(&self) -> String {
        match self {
            Self::BundleTampered => "the bundle's digest does not match its content".into(),
            Self::UnsupportedSchema { found } => {
                format!("the bundle is schema {found} and this build reads major 1")
            }
            Self::RunNotFinished => "the run has not ended".into(),
            Self::RunFailed { exit } => format!("the run ended with exit {exit:?}, not 0"),
            Self::RunDirty => "the run changed the worktree while it ran".into(),
            Self::InputChanged => {
                "the checked out input is not the one the run was bound to, so an exit code of 0 says nothing about it".into()
            }
            Self::WorktreeDirty => "the worktree has changes that no commit holds".into(),
            Self::PolicyChanged => "the gate's steps or limits changed since the run".into(),
            Self::StepListChanged { missing, extra } => format!(
                "the required steps changed: now required but not bound {missing:?}, bound but no longer required {extra:?}"
            ),
            Self::StepMissing { step } => format!("step {step} is required and has no receipt"),
            Self::ToolchainChanged => "the toolchain is not the one the run used".into(),
            Self::NotLatestRun { latest } if latest.is_empty() => {
                "no run folder was found to compare with, so this cannot be the latest".into()
            }
            Self::NotLatestRun { latest } => {
                format!("a later run of this part exists: {latest}")
            }
            Self::ReceiptMissing { step } => format!("the journal has no receipt for step {step}"),
            Self::ReceiptTampered { step } => {
                format!("the receipt of step {step} does not match its digest")
            }
            Self::ReceiptRevised { step, bound, latest } => format!(
                "the receipt of step {step} was bound at revision {bound} and the journal is at {latest}"
            ),
            Self::ReceiptInputMismatch { step } => format!(
                "the job of step {step} was made for another input or toolchain than the bundle names"
            ),
            Self::AttemptSuperseded { step, latest } => {
                format!("step {step} has attempt {latest}, which is newer than the bound one")
            }
            Self::StepNotSucceeded { step, class } => {
                format!("step {step} ended as {class}, not succeeded")
            }
            Self::StepWarnings { step, warnings } => {
                format!("step {step} exited 0 with {warnings} warnings")
            }
            Self::StepHeld { step } => {
                format!("step {step} is held with an unknown outcome")
            }
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Verdict {
    Holds,
    Rejected(Vec<Rejection>),
}

pub fn recheck(
    journal: &Journal,
    bundle: &Bundle,
    now: &Facts,
    latest_run: Option<&str>,
) -> Verdict {
    if let Err(Error::UnsupportedSchema { found, .. }) = bundle.schema_version.check_readable() {
        return Verdict::Rejected(vec![Rejection::UnsupportedSchema { found }]);
    }
    if bundle.verify().is_err() {
        return Verdict::Rejected(vec![Rejection::BundleTampered]);
    }
    let bound = &bundle.binding;
    let mut out = Vec::new();
    if !bundle.run.ended {
        out.push(Rejection::RunNotFinished);
    } else if bundle.run.exit != Some(0) {
        out.push(Rejection::RunFailed {
            exit: bundle.run.exit,
        });
    }
    if bundle.run.dirty {
        out.push(Rejection::RunDirty);
    }
    if bound.input != now.input {
        out.push(Rejection::InputChanged);
    }
    if !now.clean {
        out.push(Rejection::WorktreeDirty);
    }
    if bound.policy != now.policy {
        out.push(Rejection::PolicyChanged);
    }
    if bound.toolchain != now.toolchain {
        out.push(Rejection::ToolchainChanged);
    }
    let missing: Vec<String> = now
        .steps
        .iter()
        .filter(|step| !bound.steps.contains(step))
        .cloned()
        .collect();
    let extra: Vec<String> = bound
        .steps
        .iter()
        .filter(|step| !now.steps.contains(step))
        .cloned()
        .collect();
    if !missing.is_empty() || !extra.is_empty() {
        out.push(Rejection::StepListChanged { missing, extra });
    }
    match latest_run {
        Some(latest) if latest == bundle.run.folder => {}
        Some(latest) => out.push(Rejection::NotLatestRun {
            latest: latest.into(),
        }),
        None => out.push(Rejection::NotLatestRun {
            latest: String::new(),
        }),
    }
    for name in &bound.steps {
        if bundle.steps.iter().all(|entry| &entry.name != name) {
            out.push(Rejection::StepMissing { step: name.clone() });
        }
    }
    for entry in &bundle.steps {
        let step = entry.name.clone();
        let Ok(receipts) = journal.receipts(entry.attempt_id) else {
            out.push(Rejection::ReceiptTampered { step });
            continue;
        };
        let Some(latest) = receipts.last() else {
            out.push(Rejection::ReceiptMissing { step });
            continue;
        };
        if latest.revision != entry.receipt_revision {
            out.push(Rejection::ReceiptRevised {
                step: step.clone(),
                bound: entry.receipt_revision,
                latest: latest.revision,
            });
        } else if latest.digest.as_ref() != Some(&entry.receipt_digest) {
            out.push(Rejection::ReceiptTampered { step: step.clone() });
        }
        if latest.outcome.class != OutcomeClass::Succeeded {
            out.push(Rejection::StepNotSucceeded {
                step: step.clone(),
                class: latest.outcome.class.as_str().into(),
            });
        }
        if entry.warnings > 0 {
            out.push(Rejection::StepWarnings {
                step: step.clone(),
                warnings: entry.warnings,
            });
        }
        let attempts = journal.attempts(entry.job_id).unwrap_or_default();
        match attempts.iter().find(|a| a.attempt_id == entry.attempt_id) {
            None => out.push(Rejection::ReceiptMissing { step: step.clone() }),
            Some(attempt) => {
                if attempt.held {
                    out.push(Rejection::StepHeld { step: step.clone() });
                }
                let newest = attempts.iter().map(|a| a.number).max().unwrap_or(0);
                if newest > attempt.number {
                    out.push(Rejection::AttemptSuperseded {
                        step: step.clone(),
                        latest: newest,
                    });
                }
            }
        }
        let made_for = journal.job(entry.job_id).ok().flatten();
        let same = made_for.is_some_and(|job| {
            job.input.digest.as_ref() == Some(&bound.input) && job.toolchain == bound.toolchain
        });
        if !same {
            out.push(Rejection::ReceiptInputMismatch { step });
        }
    }
    if out.is_empty() {
        Verdict::Holds
    } else {
        Verdict::Rejected(out)
    }
}
