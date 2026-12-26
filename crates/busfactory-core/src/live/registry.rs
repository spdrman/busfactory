use std::collections::BTreeMap;
use std::path::PathBuf;

use serde::{Deserialize, Serialize};
use uuid::Uuid;

use super::watch::{CliEvent, CliState, Usage};
use crate::route::sched::{JourneyState, Status};

pub const STALLED_AFTER_MS: u64 = 10 * 60 * 1000;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct Caps {
    pub journeys: usize,
    pub shifts: usize,
    pub clis_per_account: usize,
}

#[derive(Clone, PartialEq, Eq, Debug, thiserror::Error)]
pub enum Refusal {
    #[error("{live} journeys are running and the limit is {max} (limits.max_live_journeys): stop one or wait for one to end")]
    Journeys { live: usize, max: usize },
    #[error("{live} shifts are running and the limit is {max} (limits.max_concurrent_shifts)")]
    Shifts { live: usize, max: usize },
    #[error("{live} CLIs are running on account {account} and the limit is {max} (limits.max_clis_per_account)")]
    Account {
        account: String,
        live: usize,
        max: usize,
    },
    #[error("the limit files could not be used: {reason}")]
    Files { reason: String },
    #[error("another stop is writing in {path}: this one waits for it")]
    Checkout { path: String },
    #[error("{reason}")]
    Approval { reason: String },
    #[error("the journey is still going with {clis} CLIs: stop it first")]
    StillGoing { clis: usize },
}

#[derive(Clone, PartialEq, Debug, Serialize, Deserialize)]
#[serde(tag = "change", rename_all = "snake_case")]
pub enum Change {
    Started {
        route: String,
        project: PathBuf,
    },
    State {
        state: JourneyState,
    },
    Spent {
        by_stop: BTreeMap<String, f64>,
    },
    Held {
        stop: String,
        reason: Option<String>,
    },
    Stop {
        stop: String,
        status: Status,
    },
    CliStarted {
        cli: Uuid,
        stop: String,
        attempt: u32,
        account: String,
    },
    Cli {
        cli: Uuid,
        event: CliEvent,
    },
    Asks {
        cli: Uuid,
        question: Option<String>,
    },
    Note {
        cli: Uuid,
        text: String,
    },
    Closed,
}

#[derive(Clone, PartialEq, Debug, Serialize, Deserialize)]
pub struct JourneyEvent {
    pub journey: Uuid,
    pub at_unix_ms: u64,
    pub change: Change,
}

#[derive(Clone, PartialEq, Debug, Serialize, Deserialize)]
pub struct CliRow {
    pub stop: String,
    pub attempt: u32,
    pub account: String,
    #[serde(default)]
    pub started_ms: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub failure: Option<String>,
    pub state: CliState,
    pub since_ms: u64,
    pub heard_ms: u64,
    pub usage: Option<Usage>,
    pub asks: Option<String>,
    pub note: Option<String>,
}

impl CliRow {
    fn live(&self) -> bool {
        !matches!(self.state, CliState::Ended { .. })
    }

    pub fn stalled(&self, now_ms: u64) -> bool {
        matches!(self.state, CliState::Starting | CliState::Working)
            && now_ms.saturating_sub(self.heard_ms) >= STALLED_AFTER_MS
    }
}

#[derive(Clone, PartialEq, Debug, Serialize, Deserialize)]
pub struct Journey {
    pub route: String,
    pub project: PathBuf,
    pub started_ms: u64,
    pub state: JourneyState,
    pub stops: BTreeMap<String, Status>,
    pub clis: BTreeMap<Uuid, CliRow>,
    #[serde(default)]
    pub spent: BTreeMap<String, f64>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub held: BTreeMap<String, String>,
}

impl Journey {
    pub fn costs(&self) -> BTreeMap<String, f64> {
        let mut all = self.spent.clone();
        for row in self.clis.values() {
            if let Some(usd) = row.usage.as_ref().and_then(|u| u.estimated_cost_usd) {
                *all.entry(row.stop.clone()).or_default() += usd;
            }
        }
        all
    }

    pub fn cost_usd(&self) -> f64 {
        self.costs().values().sum()
    }

    pub(super) fn live_clis(&self) -> usize {
        self.clis.values().filter(|c| c.live()).count()
    }

    fn going(&self) -> bool {
        self.live_clis() > 0
            || !matches!(
                self.state,
                JourneyState::Completed
                    | JourneyState::Failed
                    | JourneyState::Cancelled
                    | JourneyState::Interrupted
            )
    }
}

#[derive(Clone, Debug)]
pub struct Registry {
    caps: Caps,
    journeys: BTreeMap<Uuid, Journey>,
}

impl Registry {
    pub fn new(caps: Caps) -> Self {
        Self {
            caps,
            journeys: BTreeMap::new(),
        }
    }

    pub fn journeys(&self) -> &BTreeMap<Uuid, Journey> {
        &self.journeys
    }

    pub fn room_for_journey(&self) -> Result<(), Refusal> {
        let live = self.journeys.values().filter(|j| j.going()).count();
        let max = self.caps.journeys;
        if live >= max {
            return Err(Refusal::Journeys { live, max });
        }
        Ok(())
    }

    pub fn room_for_cli(&self, account: &str, other_shifts: usize) -> Result<(), Refusal> {
        let clis = || {
            self.journeys
                .values()
                .flat_map(|j| j.clis.values())
                .filter(|c| c.live())
        };
        let (live, max) = (clis().count() + other_shifts, self.caps.shifts);
        if live >= max {
            return Err(Refusal::Shifts { live, max });
        }
        let live = clis().filter(|c| c.account == account).count();
        let max = self.caps.clis_per_account;
        if live >= max {
            return Err(Refusal::Account {
                account: account.to_owned(),
                live,
                max,
            });
        }
        Ok(())
    }

    pub fn may_close(&self, journey: Uuid) -> Result<(), Refusal> {
        match self.journeys.get(&journey).filter(|j| j.going()) {
            Some(j) => Err(Refusal::StillGoing {
                clis: j.live_clis(),
            }),
            None => Ok(()),
        }
    }

    pub fn apply(&mut self, event: &JourneyEvent) {
        let at = event.at_unix_ms;
        match &event.change {
            Change::Started { route, project } => {
                self.journeys.entry(event.journey).or_insert(Journey {
                    route: route.clone(),
                    project: project.clone(),
                    started_ms: at,
                    state: JourneyState::Queued,
                    stops: BTreeMap::new(),
                    clis: BTreeMap::new(),
                    spent: BTreeMap::new(),
                    held: BTreeMap::new(),
                });
                return;
            }
            Change::Closed => {
                if self.may_close(event.journey).is_ok() {
                    self.journeys.remove(&event.journey);
                }
                return;
            }
            _ => {}
        }
        let Some(journey) = self.journeys.get_mut(&event.journey) else {
            return;
        };
        match &event.change {
            Change::State { state } => journey.state = *state,
            Change::Spent { by_stop } => journey.spent.clone_from(by_stop),
            Change::Held { stop, reason } => match reason {
                Some(reason) => {
                    journey.held.insert(stop.clone(), reason.clone());
                }
                None => {
                    journey.held.remove(stop);
                }
            },
            Change::Stop { stop, status } => {
                journey.stops.insert(stop.clone(), status.clone());
                let newest = journey.clis.values_mut().rfind(|row| row.stop == *stop);
                if let (Status::Failed { reason, .. }, Some(row)) = (status, newest) {
                    row.failure.get_or_insert_with(|| reason.clone());
                }
            }
            Change::CliStarted {
                cli,
                stop,
                attempt,
                account,
            } => {
                journey.clis.entry(*cli).or_insert(CliRow {
                    stop: stop.clone(),
                    attempt: *attempt,
                    account: account.clone(),
                    started_ms: at,
                    failure: None,
                    state: CliState::Starting,
                    since_ms: at,
                    heard_ms: at,
                    usage: None,
                    asks: None,
                    note: None,
                });
            }
            Change::Cli { cli, event } => {
                if let Some(row) = journey.clis.get_mut(cli) {
                    row.heard_ms = at;
                    match event {
                        CliEvent::State { state } => {
                            if matches!(state, CliState::Ended { .. }) {
                                row.asks = None;
                            }
                            row.state = state.clone();
                            row.since_ms = at;
                        }
                        CliEvent::Usage { usage } => row.usage = Some(usage.clone()),
                        CliEvent::TurnEnded { failed } => {
                            if failed.is_some() {
                                row.failure.clone_from(failed);
                            }
                        }
                        CliEvent::PromptSeen { .. } | CliEvent::Session { .. } => {}
                    }
                }
            }
            Change::Asks { cli, question } => {
                if let Some(row) = journey.clis.get_mut(cli) {
                    row.asks.clone_from(question);
                }
            }
            Change::Note { cli, text } => {
                if let Some(row) = journey.clis.get_mut(cli) {
                    row.note = Some(text.clone());
                }
            }
            Change::Started { .. } | Change::Closed => {}
        }
    }
}
