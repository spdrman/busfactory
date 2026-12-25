//! What has to stay true however a fleet is abused, judged from what clients can see. Feed
//! [`History`] every sample; anything in `violations` is a bug.
//!
//! The seat reservation sum compares two answers (passengers, then buses), so it counts only passengers that read
//! as starting or running. The lab script also checks the same bound on the buses themselves.

use std::collections::{BTreeMap, BTreeSet};

use busfactory_depot_core::api::{ListQuery, MAX_LIST_LIMIT};
use busfactory_depot_core::client::DepotClient;
use busfactory_depot_core::{
    BusInfo, DepotError, OutcomeKind, PassengerState, PassengerStatus, ResourceRequest, TicketId,
};

/// Whether the lifecycle table gets from `from` to `to` in any number of steps. A client that
/// polls misses steps; it must never see a move that no walk of the table makes.
fn reachable(from: PassengerState, to: PassengerState) -> bool {
    let mut seen = vec![from];
    let mut i = 0;
    while i < seen.len() {
        for next in PassengerState::ALL {
            if seen[i].can_become(next) && !seen.contains(&next) {
                seen.push(next);
            }
        }
        i += 1;
    }
    seen.contains(&to)
}

#[derive(Default)]
pub struct History {
    passengers: BTreeMap<TicketId, PassengerStatus>,
    retried: BTreeSet<TicketId>,
    pub violations: BTreeSet<String>,
    /// The most passengers seen running at once.
    pub peak_running: usize,
}

impl History {
    /// A retry was asked for, so one new trip of this passenger is expected.
    pub fn retried(&mut self, passenger: TicketId) {
        self.retried.insert(passenger);
    }

    pub fn latest(&self) -> impl Iterator<Item = &PassengerStatus> {
        self.passengers.values()
    }

    /// Reads every passenger and bus through the client and judges them. A fleet that cannot be
    /// reached says nothing either way, and the error comes back.
    pub async fn sample(&mut self, client: &dyn DepotClient) -> Result<(), DepotError> {
        let mut passengers = Vec::new();
        let mut query = ListQuery {
            limit: Some(MAX_LIST_LIMIT),
            ..ListQuery::default()
        };
        loop {
            let page = client.list(&query).await?;
            passengers.extend(page.passengers);
            query.cursor = page.next_cursor;
            if query.cursor.is_none() {
                break;
            }
        }
        let buses = client.buses().await?;
        self.observe(&passengers, &buses.buses);
        Ok(())
    }

    /// `passengers` is the whole list: a passenger missing from it has been lost.
    pub fn observe(&mut self, passengers: &[PassengerStatus], buses: &[BusInfo]) {
        let present: BTreeSet<TicketId> = passengers.iter().map(|j| j.id).collect();
        for id in self.passengers.keys().filter(|id| !present.contains(id)) {
            self.violations
                .insert(format!("passenger {id} disappeared"));
        }
        for passenger in passengers {
            let (id, state) = (passenger.id, passenger.state);
            if let Some(old) = self.passengers.get(&id) {
                let (was, now) = (&old.trip, &passenger.trip);
                if now.number != was.number {
                    if now.number != was.number + 1 || !self.retried.remove(&id) {
                        self.violations.insert(format!(
                            "passenger {id} went from trip {} to {} without a retry",
                            was.number, now.number
                        ));
                    }
                } else if now.id != was.id {
                    self.violations
                        .insert(format!("passenger {id} trip {} was replaced", now.number));
                } else if old.state != state && !reachable(old.state, state) {
                    self.violations.insert(format!(
                        "passenger {id} went from {} to {}",
                        old.state.as_str(),
                        state.as_str()
                    ));
                }
            }
            let proven = passenger.trip.outcome.as_ref().is_some_and(|o| {
                o.outcome == OutcomeKind::Succeeded && o.command_exit_code == Some(0)
            });
            if state == PassengerState::Succeeded && !proven {
                self.violations.insert(format!(
                    "passenger {id} succeeded without an exit 0 to show"
                ));
            }
            self.passengers.insert(id, passenger.clone());
        }
        let running = passengers
            .iter()
            .filter(|j| j.state == PassengerState::Running)
            .count();
        self.peak_running = self.peak_running.max(running);
        for w in buses {
            let placed = passengers
                .iter()
                .filter(|j| matches!(j.state, PassengerState::Starting | PassengerState::Running))
                .filter(|j| j.trip.bus_id.as_deref() == Some(w.id.as_str()))
                .fold(ResourceRequest::default(), |sum, j| ResourceRequest {
                    nano_cpus: sum.nano_cpus + j.request.resources.nano_cpus,
                    memory_bytes: sum.memory_bytes + j.request.resources.memory_bytes,
                });
            if !placed.fits(&w.total) || w.reserved.is_some_and(|r| !r.fits(&w.total)) {
                self.violations
                    .insert(format!("bus {} is reserved past its capacity", w.id));
            }
        }
    }
}
