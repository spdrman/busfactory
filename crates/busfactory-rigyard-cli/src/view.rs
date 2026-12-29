use busfactory_rigyard_admission::model::{self, Status};
use busfactory_rigyard_journal::schema::{JobPhase, OutcomeClass};
use busfactory_rigyard_launch::report::Report;
use serde::Serialize;
use uuid::Uuid;

use crate::exit::{Fail, Res, NOT_FOUND};
use crate::state::{tick, State};

#[derive(Clone, Debug, Default, PartialEq, Serialize)]
pub struct JobView {
    pub job_id: String,
    pub state: String,
    pub reason_code: Option<String>,
    pub reason: Option<String>,
    pub refusals: Vec<String>,
    pub project: String,
    pub principal: String,
    pub client: Option<String>,
    pub command: Vec<String>,
    pub cwd: String,
    pub priority: String,
    pub cpus: String,
    pub memory: String,
    pub attempts: u32,
    pub host: Option<String>,
    pub reservation: Option<String>,
    pub exit_code: Option<i32>,
    pub signal: Option<i32>,
    pub detail: Option<String>,
    pub protection: Option<String>,
    pub why_not_hard: Vec<String>,
    pub cancel_requested: bool,
    pub retry_of: Option<String>,
    pub submitted_ms: u64,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize)]
pub struct ReservationRow {
    pub job_id: String,
    pub project: String,
    pub cpus: String,
    pub memory: String,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize)]
pub struct HostRow {
    pub host_id: String,
    pub aliases: Vec<String>,
    pub cpus_total: String,
    pub cpus_free: String,
    pub memory_total: String,
    pub memory_free: String,
    pub slots_in_use: u32,
    pub slots_limit: u32,
    pub blocked_code: Option<String>,
    pub blocked: Option<String>,
    pub reservations: Vec<ReservationRow>,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize)]
pub struct Counts {
    pub queued: u32,
    pub running: u32,
    pub held: u32,
    pub settled: u32,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize)]
pub struct Overview {
    pub tick: u64,
    pub counts: Counts,
    pub jobs: Vec<JobView>,
    pub hosts: Vec<HostRow>,
}

impl JobView {
    pub fn is_over(&self) -> bool {
        !matches!(self.state.as_str(), "queued" | "dispatching" | "running")
    }
}

pub fn job_view(state: &State, job_id: Uuid) -> Res<JobView> {
    let job = state
        .journal
        .job(job_id)?
        .ok_or_else(|| Fail::new(NOT_FOUND, format!("no job {job_id}")))?;
    let status = state.journal.status(job_id)?;
    let attempts = state.journal.attempts(job_id)?;
    let latest = attempts.last();
    let receipt = match latest {
        Some(attempt) => state.journal.receipts(attempt.attempt_id)?.pop(),
        None => None,
    };
    let cancel_requested = status.cancel_requested_ms.is_some();
    let mut view = JobView {
        job_id: job_id.to_string(),
        project: job.trust.project.clone(),
        principal: job.principal.name.clone(),
        client: job.principal.client.clone(),
        command: job.command.argv.clone(),
        cwd: job.command.cwd.clone(),
        priority: format!("{:?}", job.priority).to_lowercase(),
        cpus: model::cpus(job.resources.nano_cpus),
        memory: model::size(job.resources.memory_bytes),
        attempts: u32::try_from(attempts.len()).unwrap_or(u32::MAX),
        cancel_requested,
        retry_of: job
            .idempotency_key
            .strip_prefix("retry:")
            .and_then(|rest| rest.split(':').next())
            .map(str::to_owned),
        submitted_ms: job.submitted_ms,
        ..JobView::default()
    };
    if let Some(attempt) = latest {
        view.host = Some(attempt.intent.target.name.clone());
        view.reservation = attempt.intent.reservation_id.clone();
        let path = state
            .dir
            .join("runs")
            .join(format!("{job_id}-{}.report.json", attempt.number));
        if let Some(report) = std::fs::read_to_string(path)
            .ok()
            .and_then(|text| serde_json::from_str::<Report>(&text).ok())
        {
            view.protection = Some(report.level.to_string());
            view.why_not_hard = report.why_not_hard;
        }
    }
    if let Some(receipt) = &receipt {
        view.exit_code = receipt.outcome.command_exit_code;
        view.signal = receipt.outcome.signal;
        view.detail = receipt.outcome.message.clone();
    }
    let name = match status.phase {
        JobPhase::Queued => match state.ledger.status(job_id, 1, tick()) {
            _ if cancel_requested => "cancelled",
            Ok(Status::Queued(reason)) => {
                view.reason_code = Some(reason.code().to_owned());
                view.reason = Some(reason.to_string());
                "queued"
            }
            Ok(Status::Ready) => {
                view.reason_code = Some("ready".into());
                view.reason = Some("capacity is free and the next admission pass starts it".into());
                "queued"
            }
            Ok(Status::Admitted(_)) => "dispatching",
            Ok(Status::Refused(list)) => {
                view.refusals = list.iter().map(ToString::to_string).collect();
                "refused"
            }
            Ok(Status::Cancelled) => "cancelled",
            Ok(Status::Released) | Err(_) => "queued",
        },
        JobPhase::Dispatching => "dispatching",
        JobPhase::Running => "running",
        JobPhase::Held => "unknown",
        JobPhase::Settled => match status.last_class {
            Some(OutcomeClass::Rejected)
                if receipt
                    .as_ref()
                    .and_then(|r| r.outcome.error_code.as_deref())
                    == Some("unschedulable") =>
            {
                view.refusals = view.detail.take().into_iter().collect();
                "refused"
            }
            Some(class) => class.as_str(),
            None => "settled",
        },
    };
    view.state = name.to_owned();
    if cancel_requested && view.state == "running" {
        view.reason = Some("cancel requested, waiting for the command to end".into());
    }
    Ok(view)
}

pub fn overview(state: &State, limit: usize) -> Res<Overview> {
    let now = tick();
    let mut jobs = Vec::new();
    for id in state.journal.jobs()?.into_iter().take(limit) {
        jobs.push(job_view(state, id)?);
    }
    let mut counts = Counts::default();
    for job in &jobs {
        match job.state.as_str() {
            "queued" => counts.queued += 1,
            "dispatching" | "running" => counts.running += 1,
            "unknown" => counts.held += 1,
            _ => counts.settled += 1,
        }
    }
    let active = state.ledger.active()?;
    let hosts = state
        .ledger
        .hosts(now)?
        .into_iter()
        .map(|host| HostRow {
            reservations: active
                .iter()
                .filter(|a| a.host_id == host.host_id)
                .filter_map(|a| jobs.iter().find(|j| j.job_id == a.job_id.to_string()))
                .map(|j| ReservationRow {
                    job_id: j.job_id.clone(),
                    project: j.project.clone(),
                    cpus: j.cpus.clone(),
                    memory: j.memory.clone(),
                })
                .collect(),
            host_id: host.host_id,
            aliases: host.aliases,
            cpus_total: model::cpus(host.nano_cpus),
            cpus_free: model::cpus(host.nano_cpus_free),
            memory_total: model::size(host.memory_bytes),
            memory_free: model::size(host.memory_free),
            slots_in_use: host.slots_in_use,
            slots_limit: host.limits.slots,
            blocked_code: host.blocked.as_ref().map(|r| r.code().to_owned()),
            blocked: host.blocked.as_ref().map(ToString::to_string),
        })
        .collect();
    Ok(Overview {
        tick: now,
        counts,
        jobs,
        hosts,
    })
}
