use crate::error::{Error, Result};
use crate::schema::{
    DispatchIntent, EndEvidence, Evidence, InputKind, Job, Outcome, OutcomeClass, TargetKind,
    UnknownReason,
};

fn bad<T>(message: impl Into<String>) -> Result<T> {
    Err(Error::Invalid(message.into()))
}

impl Job {
    pub fn validate(&self) -> Result<()> {
        self.schema_version.check_readable()?;
        if self.command.argv.first().is_none_or(String::is_empty) {
            return bad("the command needs a program in argv[0]");
        }
        if self.idempotency_key.is_empty() || self.principal.name.is_empty() {
            return bad("a job needs a principal name and an idempotency key");
        }
        if self.limits.execution_timeout_seconds == 0 {
            return bad("execution_timeout_seconds must be above zero");
        }
        if self.lane.is_some() && self.wave.is_none() {
            return bad("a lane belongs to a wave");
        }
        match (self.input.kind, &self.input.digest) {
            (InputKind::Empty, Some(_)) => return bad("an empty input has no digest"),
            (InputKind::Tree | InputKind::Luggage, None) => {
                return bad("a tree or luggage input needs its digest")
            }
            _ => {}
        }
        if self.env.windows(2).any(|pair| pair[0].name >= pair[1].name) {
            return bad("env entries are sorted by name and unique");
        }
        if self
            .env
            .iter()
            .any(|entry| entry.redacted == entry.value.is_some())
        {
            return bad("an env entry has a value exactly when it is not redacted");
        }
        Ok(())
    }
}

impl DispatchIntent {
    pub fn validate(&self) -> Result<()> {
        if self.target.name.is_empty() {
            return bad("the dispatch intent names its target");
        }
        if self.reservation_id.as_deref() == Some("") {
            return bad("a reservation id is not empty");
        }
        Ok(())
    }
}

impl Outcome {
    pub fn unknown(reason: UnknownReason) -> Self {
        Self {
            class: OutcomeClass::Unknown,
            unknown_reason: Some(reason),
            end_evidence: EndEvidence::None,
            command_exit_code: None,
            signal: None,
            raw_exit: None,
            oom: Default::default(),
            error_code: None,
            message: None,
        }
    }

    pub fn validate(&self, target: TargetKind, launched: bool) -> Result<()> {
        if self.end_evidence == EndEvidence::Unrecognized
            || self.unknown_reason == Some(UnknownReason::Unrecognized)
        {
            return bad("unrecognized values are read from newer records and never written");
        }
        if (self.class == OutcomeClass::Unknown) != self.unknown_reason.is_some() {
            return bad("unknown_reason is set exactly when the class is unknown");
        }
        let strong = matches!(
            self.end_evidence,
            EndEvidence::RuntimeReport | EndEvidence::RemoteAck | EndEvidence::ImportedRecord
        );
        let proven = strong
            || (self.end_evidence == EndEvidence::LocalChildReaped && target != TargetKind::Offrig);
        match self.class {
            OutcomeClass::Unknown => {}
            OutcomeClass::Rejected => {
                if launched && !strong {
                    return bad("a launched attempt is rejected only with a runtime report or a remote acknowledgement that it never started");
                }
                if self.command_exit_code.is_some() || self.signal.is_some() {
                    return bad("a rejected attempt never ran, so it has no exit code or signal");
                }
            }
            class => {
                if !proven {
                    return bad(format!(
                        "{} needs proof that the process ended, {:?} is not enough on this target",
                        class.as_str(),
                        self.end_evidence
                    ));
                }
            }
        }
        match self.class {
            OutcomeClass::Succeeded
                if self.command_exit_code != Some(0) || self.signal.is_some() =>
            {
                bad("succeeded means exit code 0 and no signal")
            }
            OutcomeClass::CommandFailed
                if self.signal.is_none()
                    && !self.command_exit_code.is_some_and(|code| code != 0) =>
            {
                bad("command_failed needs a non-zero exit code or a signal")
            }
            _ => Ok(()),
        }
    }
}

impl Evidence {
    pub fn validate(&self, target: TargetKind, launched: bool) -> Result<()> {
        self.outcome.validate(target, launched)?;
        if self.outcome.class == OutcomeClass::Succeeded && !self.artifacts.missing.is_empty() {
            return bad("succeeded with missing required artifacts");
        }
        if let (Some(started), Some(ended)) = (self.started_ms, self.ended_ms) {
            if ended < started {
                return bad("the run ended before it started");
            }
        }
        let mut names: Vec<&str> = self
            .artifacts
            .files
            .iter()
            .map(|f| f.name.as_str())
            .collect();
        names.sort_unstable();
        if names.windows(2).any(|pair| pair[0] == pair[1]) {
            return bad("two artifacts share a name");
        }
        Ok(())
    }
}
