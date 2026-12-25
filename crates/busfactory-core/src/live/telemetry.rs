use serde::Serialize;
use uuid::Uuid;

use super::registry::{CliRow, Journey};
use super::watch::{CliState, Usage};
use crate::route::sched::{JourneyState, Status};

#[derive(Clone, PartialEq, Debug, Serialize)]
pub struct CliTelemetry {
    pub journey: Uuid,
    pub route: String,
    pub cli: Uuid,
    pub stop: String,
    pub attempt: u32,
    pub account: String,
    pub state: CliState,
    pub needs_person: bool,
    pub started_ms: u64,
    pub ended_ms: Option<u64>,
    pub in_state_ms: u64,
    pub stop_ms: u64,
    pub usage: Option<Usage>,
    pub stalled: bool,
    pub failure: Option<String>,
}

fn ended(row: &CliRow) -> bool {
    matches!(row.state, CliState::Ended { .. })
}

fn row_needs_person(row: &CliRow) -> bool {
    !ended(row) && (matches!(row.state, CliState::Waiting { .. }) || row.asks.is_some())
}

pub fn needs_person(journey: &Journey) -> bool {
    if matches!(
        journey.state,
        JourneyState::Completed | JourneyState::Failed | JourneyState::Cancelled
    ) {
        return false;
    }
    matches!(
        journey.state,
        JourneyState::WaitingApproval
            | JourneyState::Interrupted
            | JourneyState::RequiresReconciliation
    ) || journey.stops.values().any(|s| {
        matches!(
            s,
            Status::WaitingApproval | Status::Escalated | Status::RequiresReconciliation
        )
    }) || journey.clis.values().any(row_needs_person)
}

pub fn telemetry(id: Uuid, journey: &Journey, now_ms: u64) -> Vec<CliTelemetry> {
    let mut rows: Vec<CliTelemetry> = journey
        .clis
        .iter()
        .map(|(cli, row)| {
            let ended_ms = ended(row).then_some(row.since_ms);
            CliTelemetry {
                journey: id,
                route: journey.route.clone(),
                cli: *cli,
                stop: row.stop.clone(),
                attempt: row.attempt,
                account: row.account.clone(),
                state: row.state.clone(),
                needs_person: row_needs_person(row),
                started_ms: row.started_ms,
                ended_ms,
                in_state_ms: if ended_ms.is_some() {
                    0
                } else {
                    now_ms.saturating_sub(row.since_ms)
                },
                stop_ms: ended_ms.unwrap_or(now_ms).saturating_sub(row.started_ms),
                usage: row.usage.clone(),
                stalled: row.stalled(now_ms),
                failure: row.failure.clone(),
            }
        })
        .collect();
    rows.sort_by(|a, b| {
        (a.started_ms, &a.stop, a.attempt, a.cli).cmp(&(b.started_ms, &b.stop, b.attempt, b.cli))
    });
    rows
}
