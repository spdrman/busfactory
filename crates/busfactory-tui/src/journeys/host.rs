use std::collections::HashMap;
use std::path::Path;
use std::sync::Arc;
use std::time::{Duration, Instant};

use busfactory_core::live::{read_left, read_live, Journey, JourneyEvent, Journeys};
use busfactory_core::route::sched::JourneyState;
use crossterm::event::Event;
use ratatui::layout::Size;
use serde_json::Value;
use tokio::sync::{broadcast, mpsc};
use uuid::Uuid;

use super::tabs::{Action, Selected, Tabs};

const FOLLOW_EVERY: Duration = Duration::from_secs(2);
const ABOVE_THE_SCREEN: u16 = 10;

pub struct Host {
    journeys: Arc<Journeys>,
    events: broadcast::Receiver<JourneyEvent>,
    typists: HashMap<Uuid, mpsc::UnboundedSender<Vec<u8>>>,
    followed: Option<Instant>,
}

impl Host {
    pub fn new(journeys: Arc<Journeys>, size: Size) -> Self {
        let events = journeys.subscribe();
        let host = Self {
            journeys,
            events,
            typists: HashMap::new(),
            followed: None,
        };
        host.resize(size.width, size.height);
        host
    }

    fn resize(&self, cols: u16, rows: u16) {
        self.journeys
            .resize(cols, rows.saturating_sub(ABOVE_THE_SCREEN));
    }

    pub async fn heard(&mut self) -> Option<JourneyEvent> {
        loop {
            match self.events.recv().await {
                Ok(event) => return Some(event),
                Err(broadcast::error::RecvError::Lagged(_)) => {}
                Err(broadcast::error::RecvError::Closed) => return None,
            }
        }
    }

    pub fn look(&mut self, tabs: &mut Tabs, journals: Option<&Path>, project: Option<&Path>) {
        let waiting = self.journeys.waiting();
        tabs.set_waiting(
            waiting
                .into_iter()
                .map(|(id, stop, why)| (id, stop, why.to_string()))
                .collect(),
        );
        if let Some(cli) = tabs.shown_cli() {
            if let Some(live) = self.journeys.live(cli) {
                tabs.set_screen(cli, live.screen());
            }
        }
        if self.followed.is_some_and(|at| at.elapsed() < FOLLOW_EVERY) {
            return;
        }
        self.followed = Some(Instant::now());
        self.typists.retain(|_, to| !to.is_closed());
        let (Some(journals), Some(project)) =
            (journals, project.and_then(|p| p.canonicalize().ok()))
        else {
            return;
        };
        let others: Vec<(Uuid, Journey)> = std::fs::read_dir(journals)
            .into_iter()
            .flatten()
            .flatten()
            .filter_map(|e| {
                let id = Uuid::parse_str(e.file_name().to_str()?).ok()?;
                let journey = read_live(&e.path()).or_else(|| read_left(&e.path()))?;
                let here = journey.project.canonicalize().ok()? == project;
                here.then_some((id, journey))
            })
            .collect();
        tabs.follow(others);
        let limits = tabs.journeys().into_iter().filter_map(|(id, journey)| {
            if journey.state != JourneyState::Interrupted {
                return None;
            }
            let plan = std::fs::read(journals.join(id.to_string()).join("plan.json")).ok()?;
            let plan: Value = serde_json::from_slice(&plan).ok()?;
            Some((id, plan["live"]["max_cost_usd"].as_f64()))
        });
        let limits = limits.collect();
        tabs.set_limits(limits);
    }

    pub fn take(
        &mut self,
        events: Vec<Event>,
        tabs: &mut Tabs,
        decide: &mut dyn FnMut(&Action) -> Result<(), String>,
    ) -> Vec<Event> {
        let mut passed = Vec::new();
        for event in events {
            let action = match &event {
                Event::Key(key) => tabs.key(*key),
                Event::Paste(text) => tabs.paste(text),
                Event::Mouse(_) if tabs.selected() != Selected::Main => Action::Nothing,
                Event::Resize(cols, rows) => {
                    self.resize(*cols, *rows);
                    Action::Pass
                }
                _ => Action::Pass,
            };
            match action {
                Action::Pass => passed.push(event),
                Action::Nothing => {}
                Action::Type { cli, bytes } => self.typed(cli, bytes),
                Action::Stop { journey } => {
                    let journeys = self.journeys.clone();
                    tokio::spawn(async move { journeys.stop(journey).await });
                }
                Action::EndStop { cli, again } => {
                    self.journeys.end_stop(cli, again);
                }
                Action::Answer { cli, text } => {
                    if !self.journeys.answer(cli, &text) {
                        tabs.say("That CLI asks nothing any more, so nothing was sent.".to_owned());
                    }
                }
                Action::CarryOn { .. } => {
                    if let Err(why) = decide(&action) {
                        tabs.say(why);
                    }
                }
                Action::Discard { journey } => match decide(&action) {
                    Ok(()) => tabs.close(journey),
                    Err(why) => tabs.say(why),
                },
            }
        }
        passed
    }

    fn typed(&mut self, cli: Uuid, bytes: Vec<u8>) {
        let journeys = &self.journeys;
        let to = self.typists.entry(cli).or_insert_with(|| {
            let (to, mut keys) = mpsc::unbounded_channel::<Vec<u8>>();
            let live = journeys.live(cli);
            tokio::spawn(async move {
                while let (Some(live), Some(bytes)) = (&live, keys.recv().await) {
                    if live.person_typed(&bytes).await.is_err() {
                        return;
                    }
                }
            });
            to
        });
        let _ = to.send(bytes);
    }
}
