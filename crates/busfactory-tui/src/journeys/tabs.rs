use std::collections::{BTreeMap, BTreeSet};

use busfactory_core::live::{
    needs_person, telemetry, Caps, Change, CliState, Journey, JourneyEvent, Registry, Screen,
};
use crossterm::event::{KeyCode, KeyEvent, KeyEventKind, KeyModifiers};
use ratatui::buffer::Buffer;
use ratatui::layout::Rect;
use uuid::Uuid;

use super::keys::encode;
use crate::theme::Theme;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Selected {
    Main,
    Journey(Uuid),
}

#[derive(Clone, PartialEq, Eq, Debug)]
pub enum Action {
    Pass,
    Nothing,
    Type { cli: Uuid, bytes: Vec<u8> },
    Stop { journey: Uuid },
}

pub struct Tabs {
    pub(super) registry: Registry,
    pub(super) followed: BTreeMap<Uuid, Journey>,
    pub(super) dismissed: BTreeSet<Uuid>,
    pub(super) order: Vec<Uuid>,
    pub(super) selected: Selected,
    pub(super) chosen: BTreeMap<Uuid, Uuid>,
    pub(super) keyboard: Option<Uuid>,
    pub(super) closing: Option<(Uuid, bool)>,
    pub(super) stopping: BTreeSet<Uuid>,
    pub(super) screens: BTreeMap<Uuid, Screen>,
}

impl Default for Tabs {
    fn default() -> Self {
        Self {
            registry: Registry::new(Caps {
                journeys: usize::MAX,
                shifts: usize::MAX,
                clis_per_account: usize::MAX,
            }),
            followed: BTreeMap::new(),
            dismissed: BTreeSet::new(),
            order: Vec::new(),
            selected: Selected::Main,
            chosen: BTreeMap::new(),
            keyboard: None,
            closing: None,
            stopping: BTreeSet::new(),
            screens: BTreeMap::new(),
        }
    }
}

fn is_ctrl_close_bracket(key: KeyEvent) -> bool {
    key.modifiers.contains(KeyModifiers::CONTROL)
        && !key.modifiers.contains(KeyModifiers::ALT)
        && matches!(key.code, KeyCode::Char(']' | '5'))
}

impl Tabs {
    pub(super) fn journey(&self, id: Uuid) -> Option<(&Journey, bool)> {
        match self.registry.journeys().get(&id) {
            Some(journey) => Some((journey, true)),
            None => self.followed.get(&id).map(|journey| (journey, false)),
        }
    }

    pub(super) fn clis_of(&self, id: Uuid) -> Vec<Uuid> {
        self.journey(id)
            .map(|(journey, _)| telemetry(id, journey, 0))
            .unwrap_or_default()
            .into_iter()
            .map(|row| row.cli)
            .collect()
    }

    pub(super) fn chosen_cli(&self, id: Uuid) -> Option<Uuid> {
        let clis = self.clis_of(id);
        self.chosen
            .get(&id)
            .filter(|cli| clis.contains(cli))
            .or(clis.first())
            .copied()
    }

    fn remove(&mut self, id: Uuid) {
        self.order.retain(|tab| *tab != id);
        self.chosen.remove(&id);
        self.stopping.remove(&id);
        if self.closing.is_some_and(|(closing, _)| closing == id) {
            self.closing = None;
        }
        if self.selected == Selected::Journey(id) {
            self.selected = Selected::Main;
            self.keyboard = None;
        }
    }

    fn reap(&mut self) {
        let gone: Vec<Uuid> = self
            .order
            .iter()
            .copied()
            .filter(|id| self.journey(*id).is_none())
            .collect();
        for id in gone {
            self.remove(id);
        }
        let done: Vec<Uuid> = self
            .stopping
            .iter()
            .copied()
            .filter(|id| self.registry.may_close(*id).is_ok())
            .collect();
        for id in done {
            self.registry.apply(&JourneyEvent {
                journey: id,
                at_unix_ms: 0,
                change: Change::Closed,
            });
            self.remove(id);
        }
        if let Some(cli) = self.keyboard {
            let ended = self.registry.journeys().values().any(|journey| {
                journey
                    .clis
                    .get(&cli)
                    .is_some_and(|row| matches!(row.state, CliState::Ended { .. }))
            });
            if ended
                || !self
                    .registry
                    .journeys()
                    .values()
                    .any(|j| j.clis.contains_key(&cli))
            {
                self.keyboard = None;
            }
        }
    }

    pub fn apply(&mut self, event: &JourneyEvent) {
        self.registry.apply(event);
        if matches!(event.change, Change::Started { .. }) && !self.order.contains(&event.journey) {
            self.followed.remove(&event.journey);
            self.order.push(event.journey);
        }
        self.reap();
    }

    pub fn follow(&mut self, others: Vec<(Uuid, Journey)>) {
        self.dismissed
            .retain(|id| others.iter().any(|(other, _)| other == id));
        self.followed = others
            .into_iter()
            .filter(|(id, _)| {
                !self.dismissed.contains(id) && !self.registry.journeys().contains_key(id)
            })
            .collect();
        for id in self.followed.keys() {
            if !self.order.contains(id) {
                self.order.push(*id);
            }
        }
        self.reap();
    }

    pub fn set_screen(&mut self, cli: Uuid, screen: Screen) {
        self.screens.insert(cli, screen);
    }

    pub fn journeys(&self) -> Vec<(Uuid, &Journey)> {
        self.order
            .iter()
            .filter_map(|id| self.journey(*id).map(|(journey, _)| (*id, journey)))
            .collect()
    }

    pub fn titles(&self) -> Vec<String> {
        let mut titles = vec!["main".to_owned()];
        for id in &self.order {
            let Some((journey, owned)) = self.journey(*id) else {
                continue;
            };
            let mut title = journey.route.clone();
            if !owned {
                title.push_str(" (ro)");
            }
            if needs_person(journey) {
                title.push_str(" !");
            }
            titles.push(title);
        }
        titles
    }

    pub fn selected(&self) -> Selected {
        self.selected
    }

    pub fn keyboard(&self) -> Option<Uuid> {
        self.keyboard
    }

    pub fn closing(&self) -> Option<Uuid> {
        self.closing.map(|(id, _)| id)
    }

    pub fn keep_chosen(&self) -> bool {
        self.closing.is_some_and(|(_, keep)| keep)
    }

    fn select(&mut self, index: usize) {
        self.selected = match index.checked_sub(1).and_then(|i| self.order.get(i)) {
            Some(id) => Selected::Journey(*id),
            None => Selected::Main,
        };
    }

    pub(super) fn position(&self) -> usize {
        match self.selected {
            Selected::Main => 0,
            Selected::Journey(id) => self
                .order
                .iter()
                .position(|t| *t == id)
                .map_or(0, |i| i + 1),
        }
    }

    fn switch(&mut self, key: KeyEvent) -> Option<Action> {
        let tabs = self.order.len() + 1;
        let ctrl = key.modifiers == KeyModifiers::CONTROL;
        let target = match key.code {
            KeyCode::Right if ctrl => (self.position() + 1) % tabs,
            KeyCode::Left if ctrl => (self.position() + tabs - 1) % tabs,
            KeyCode::Char(digit @ '1'..='9') if key.modifiers == KeyModifiers::ALT => {
                digit as usize - '1' as usize
            }
            _ => return None,
        };
        if tabs == 1 {
            return Some(Action::Pass);
        }
        if target < tabs {
            self.select(target);
        }
        Some(Action::Nothing)
    }

    fn answer_dialog(&mut self, key: KeyEvent) -> Action {
        let Some((id, keep)) = self.closing else {
            return Action::Nothing;
        };
        match key.code {
            KeyCode::Left | KeyCode::Right | KeyCode::Tab | KeyCode::BackTab => {
                self.closing = Some((id, !keep));
            }
            KeyCode::Char('k') | KeyCode::Esc => self.closing = None,
            KeyCode::Char('s') => return self.confirm_stop(id),
            KeyCode::Enter if keep => self.closing = None,
            KeyCode::Enter => return self.confirm_stop(id),
            _ => {}
        }
        Action::Nothing
    }

    fn confirm_stop(&mut self, journey: Uuid) -> Action {
        self.closing = None;
        self.stopping.insert(journey);
        Action::Stop { journey }
    }

    fn close(&mut self, id: Uuid) {
        match self.journey(id) {
            Some((_, false)) => {
                self.dismissed.insert(id);
                self.followed.remove(&id);
                self.remove(id);
            }
            Some((_, true)) if self.registry.may_close(id).is_err() => {
                self.closing = Some((id, true));
            }
            Some((_, true)) => {
                self.registry.apply(&JourneyEvent {
                    journey: id,
                    at_unix_ms: 0,
                    change: Change::Closed,
                });
                self.remove(id);
            }
            None => self.remove(id),
        }
    }

    fn move_choice(&mut self, id: Uuid, down: bool) {
        let clis = self.clis_of(id);
        let at = self
            .chosen_cli(id)
            .and_then(|cli| clis.iter().position(|c| *c == cli))
            .unwrap_or(0);
        let to = if down {
            (at + 1).min(clis.len().saturating_sub(1))
        } else {
            at.saturating_sub(1)
        };
        if let Some(cli) = clis.get(to) {
            self.chosen.insert(id, *cli);
        }
    }

    fn give_keyboard(&mut self, id: Uuid) {
        let Some((journey, true)) = self.journey(id) else {
            return;
        };
        let Some(cli) = self.chosen_cli(id) else {
            return;
        };
        let may = journey
            .clis
            .get(&cli)
            .is_some_and(|row| matches!(row.state, CliState::Idle | CliState::Waiting { .. }));
        if may {
            self.keyboard = Some(cli);
        }
    }

    pub fn key(&mut self, key: KeyEvent) -> Action {
        let on_journey = self.selected != Selected::Main;
        if key.kind == KeyEventKind::Release {
            return if on_journey {
                Action::Nothing
            } else {
                Action::Pass
            };
        }
        if let Some(cli) = self.keyboard {
            if is_ctrl_close_bracket(key) {
                self.keyboard = None;
                return Action::Nothing;
            }
            return encode(key).map_or(Action::Nothing, |bytes| Action::Type { cli, bytes });
        }
        if self.closing.is_some() {
            return self.answer_dialog(key);
        }
        if let Some(action) = self.switch(key) {
            return action;
        }
        let Selected::Journey(id) = self.selected else {
            return Action::Pass;
        };
        match key.code {
            KeyCode::Up => self.move_choice(id, false),
            KeyCode::Down => self.move_choice(id, true),
            KeyCode::Enter => self.give_keyboard(id),
            KeyCode::Char('w') if key.modifiers.is_empty() => self.close(id),
            KeyCode::Esc => self.selected = Selected::Main,
            _ => {}
        }
        Action::Nothing
    }

    pub fn paste(&mut self, text: &str) -> Action {
        if let Some(cli) = self.keyboard {
            let clean: String = text.chars().filter(|c| *c != '\x1b').collect();
            let bytes = [b"\x1b[200~".as_slice(), clean.as_bytes(), b"\x1b[201~"].concat();
            return Action::Type { cli, bytes };
        }
        if self.selected == Selected::Main {
            Action::Pass
        } else {
            Action::Nothing
        }
    }

    pub fn render(&self, area: Rect, buf: &mut Buffer, theme: &Theme, now_ms: u64) {
        super::draw::render(self, area, buf, theme, now_ms);
    }
}
