use std::collections::{BTreeMap, BTreeSet};

use busfactory_core::live::{
    needs_person, telemetry, Caps, Change, CliState, Journey, JourneyEvent, Registry, Screen,
};
use busfactory_core::route::sched::JourneyState;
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
    Overview,
}

#[derive(Clone, PartialEq, Eq, Debug)]
pub enum Action {
    Pass,
    Nothing,
    Type { cli: Uuid, bytes: Vec<u8> },
    Stop { journey: Uuid },
    EndStop { cli: Uuid, again: bool },
    Answer { cli: Uuid, text: String },
    CarryOn { journey: Uuid },
    Discard { journey: Uuid },
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(super) enum Ends {
    Tab(Uuid),
    Try(Uuid),
    Stop(Uuid),
    Journey(Uuid),
}

pub struct Tabs {
    pub(super) registry: Registry,
    pub(super) followed: BTreeMap<Uuid, Journey>,
    pub(super) dismissed: BTreeSet<Uuid>,
    pub(super) order: Vec<Uuid>,
    pub(super) selected: Selected,
    pub(super) chosen: BTreeMap<Uuid, Uuid>,
    pub(super) keyboard: Option<Uuid>,
    pub(super) sure: Option<(Ends, bool)>,
    pub(super) asked: Vec<Uuid>,
    pub(super) notice: Option<String>,
    pub(super) refused: BTreeMap<Uuid, String>,
    pub(super) stopping: BTreeSet<Uuid>,
    pub(super) screens: BTreeMap<Uuid, Screen>,
    pub(super) waiting: Vec<(Uuid, String, String)>,
    pub(super) answering: Option<(Uuid, String)>,
    pub(super) over: Option<Uuid>,
    pub(super) quitting: Option<(Selected, bool)>,
    quit_agreed: bool,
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
            sure: None,
            asked: Vec::new(),
            notice: None,
            refused: BTreeMap::new(),
            stopping: BTreeSet::new(),
            screens: BTreeMap::new(),
            waiting: Vec::new(),
            answering: None,
            over: None,
            quitting: None,
            quit_agreed: false,
        }
    }
}

const NOT_HERE: &str =
    "No CLI of this journey runs in this busfactory, so there is nothing to answer or end here.";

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
        self.sure
            .take_if(|(ends, _)| matches!(ends, Ends::Tab(of) | Ends::Journey(of) if *of == id));
        if self.selected == Selected::Journey(id) {
            self.selected = Selected::Main;
            self.keyboard = None;
            self.quitting = None;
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
        let going = |cli: &Uuid| {
            self.registry.journeys().values().any(|journey| {
                journey
                    .clis
                    .get(cli)
                    .is_some_and(|row| !matches!(row.state, CliState::Ended { .. }))
            })
        };
        self.answering.take_if(|(cli, _)| !going(cli));
        self.sure
            .take_if(|(ends, _)| matches!(ends, Ends::Try(cli) | Ends::Stop(cli) if !going(cli)));
        self.asked.retain(going);
        let known = |cli: &Uuid| {
            let mut all = self.registry.journeys().values();
            all.any(|journey| journey.clis.contains_key(cli))
        };
        self.screens.retain(|cli, _| known(cli));
        if self.selected == Selected::Overview && self.order.len() < 2 {
            self.selected = Selected::Main;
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
        if let Change::Asks { cli, question } = &event.change {
            if question.is_none() {
                self.asked.retain(|asked| asked != cli);
            } else if !self.asked.contains(cli) {
                self.asked.push(*cli);
            }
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

    pub fn set_waiting(&mut self, waiting: Vec<(Uuid, String, String)>) {
        self.waiting = waiting;
    }

    pub fn set_refused(&mut self, refused: BTreeMap<Uuid, String>) {
        self.refused = refused;
    }

    pub fn say(&mut self, notice: String) {
        self.notice = Some(notice);
    }

    pub fn is_empty(&self) -> bool {
        self.order.is_empty()
    }

    pub fn shown_cli(&self) -> Option<Uuid> {
        match self.selected {
            Selected::Journey(id) => self.chosen_cli(id),
            _ => None,
        }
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
        if self.order.len() > 1 {
            titles.push("all".to_owned());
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
        match self.sure {
            Some((Ends::Tab(id), _)) => Some(id),
            _ => None,
        }
    }

    pub fn keep_chosen(&self) -> bool {
        self.sure.is_some_and(|(_, keep)| keep)
    }

    fn select(&mut self, index: usize) {
        self.selected = match index.checked_sub(1).and_then(|i| self.order.get(i)) {
            Some(id) => Selected::Journey(*id),
            None if index > 0 => Selected::Overview,
            None => Selected::Main,
        };
    }

    pub(super) fn position(&self) -> usize {
        match self.selected {
            Selected::Main => 0,
            Selected::Overview => self.order.len() + 1,
            Selected::Journey(id) => self
                .order
                .iter()
                .position(|t| *t == id)
                .map_or(0, |i| i + 1),
        }
    }

    fn switch(&mut self, key: KeyEvent) -> Option<Action> {
        let tabs = self.order.len() + 1 + usize::from(self.order.len() > 1);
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
        let Some((ends, keep)) = self.sure else {
            return Action::Nothing;
        };
        match key.code {
            KeyCode::Left | KeyCode::Right => self.sure = Some((ends, !keep)),
            KeyCode::Esc => self.sure = None,
            KeyCode::Enter => {
                self.sure = None;
                if !keep {
                    return self.end(ends);
                }
            }
            _ => {}
        }
        Action::Nothing
    }

    fn end(&mut self, ends: Ends) -> Action {
        match ends {
            Ends::Tab(journey) if self.registry.may_close(journey).is_err() => {
                self.stopping.insert(journey);
                return Action::Stop { journey };
            }
            Ends::Tab(journey) => self.close(journey),
            Ends::Try(cli) => return Action::EndStop { cli, again: true },
            Ends::Stop(cli) => return Action::EndStop { cli, again: false },
            Ends::Journey(journey) => return Action::Discard { journey },
        }
        Action::Nothing
    }

    pub fn quit_agreed(&self) -> bool {
        self.quit_agreed
    }

    pub fn ask_to_quit(&mut self) -> bool {
        let going = |id: &&Uuid| self.registry.may_close(**id).is_err();
        let Some(id) = self.registry.journeys().keys().find(going).copied() else {
            return false;
        };
        self.open_quit(id);
        true
    }

    fn open_quit(&mut self, id: Uuid) {
        if self.quitting.is_none() {
            self.quitting = Some((self.selected, true));
        }
        self.keyboard = None;
        self.selected = Selected::Journey(id);
    }

    fn answer_quit(&mut self, key: KeyEvent) -> Action {
        let Some((from, stay)) = self.quitting else {
            return Action::Nothing;
        };
        let ctrl_c = key.modifiers == KeyModifiers::CONTROL && key.code == KeyCode::Char('c');
        match key.code {
            _ if ctrl_c => self.quit_agreed = true,
            KeyCode::Left | KeyCode::Right => self.quitting = Some((from, !stay)),
            KeyCode::Enter if !stay => self.quit_agreed = true,
            KeyCode::Esc | KeyCode::Enter => {
                self.quitting = None;
                self.selected = from;
            }
            _ => {}
        }
        Action::Nothing
    }

    pub(super) fn close(&mut self, id: Uuid) {
        match self.journey(id) {
            Some((_, false)) => {
                self.dismissed.insert(id);
                self.followed.remove(&id);
                self.remove(id);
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
        } else {
            self.open_answer(id);
        }
    }

    fn open_answer(&mut self, id: Uuid) {
        let Some((journey, true)) = self.journey(id) else {
            return self.say(NOT_HERE.to_owned());
        };
        let asks = |cli: &&Uuid| journey.clis.get(cli).is_some_and(|c| c.asks.is_some());
        let chosen = self.chosen.get(&id).filter(asks);
        match chosen.or(self.asked.iter().find(asks)).copied() {
            Some(cli) => {
                self.chosen.insert(id, cli);
                self.answering = Some((cli, String::new()));
            }
            None => self.say(
                "This journey asks you nothing now. Enter gives the keyboard to a CLI that is idle or waits."
                    .to_owned(),
            ),
        }
    }

    fn write_answer(&mut self, key: KeyEvent) -> Action {
        let Some((cli, text)) = &mut self.answering else {
            return Action::Nothing;
        };
        match key.code {
            KeyCode::Char(c) if !key.modifiers.contains(KeyModifiers::CONTROL) => text.push(c),
            KeyCode::Backspace => {
                text.pop();
            }
            KeyCode::Esc => self.answering = None,
            KeyCode::Enter if !text.trim().is_empty() => {
                let (cli, text) = (*cli, std::mem::take(text));
                self.answering = None;
                return Action::Answer { cli, text };
            }
            _ => {}
        }
        Action::Nothing
    }

    fn end_stop(&mut self, id: Uuid, ends: fn(Uuid) -> Ends) {
        let (Some((journey, true)), Some(cli)) = (self.journey(id), self.chosen_cli(id)) else {
            return self.say(NOT_HERE.to_owned());
        };
        match journey.clis.get(&cli) {
            Some(row) if matches!(row.state, CliState::Ended { .. }) => {
                let stop = row.stop.clone();
                self.say(format!(
                    "The CLI of {stop} has ended. Up and Down choose one that is going."
                ));
            }
            _ => self.sure = Some((ends(cli), true)),
        }
    }

    fn overview_key(&mut self, key: KeyEvent) {
        let rows: Vec<(Uuid, Uuid)> = self
            .order
            .iter()
            .flat_map(|id| self.clis_of(*id).into_iter().map(|cli| (*id, cli)))
            .collect();
        let at = self.overview_row(&rows);
        let to = match key.code {
            KeyCode::Up => at.saturating_sub(1),
            KeyCode::Down => (at + 1).min(rows.len().saturating_sub(1)),
            KeyCode::Enter => {
                if let Some((id, cli)) = rows.get(at) {
                    self.chosen.insert(*id, *cli);
                    self.selected = Selected::Journey(*id);
                }
                return;
            }
            KeyCode::Esc => {
                self.selected = Selected::Main;
                return;
            }
            _ => return,
        };
        self.over = rows.get(to).map(|(_, cli)| *cli);
    }

    pub(super) fn overview_row(&self, rows: &[(Uuid, Uuid)]) -> usize {
        rows.iter()
            .position(|(_, cli)| Some(*cli) == self.over)
            .unwrap_or(0)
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
        if self.quitting.is_some() {
            return self.answer_quit(key);
        }
        if on_journey && key.modifiers == KeyModifiers::CONTROL && key.code == KeyCode::Char('c') {
            let shown = match self.selected {
                Selected::Journey(id) => Some(id),
                _ => self.order.first().copied(),
            };
            if let Some(id) = shown {
                self.open_quit(id);
            }
            return Action::Nothing;
        }
        if self.sure.is_some() {
            return self.answer_dialog(key);
        }
        if self.answering.is_some() {
            return self.write_answer(key);
        }
        if let Some(action) = self.switch(key) {
            return action;
        }
        let id = match self.selected {
            Selected::Main => return Action::Pass,
            Selected::Overview => {
                self.overview_key(key);
                return Action::Nothing;
            }
            Selected::Journey(id) => id,
        };
        let interrupted = self
            .journey(id)
            .is_some_and(|(j, _)| j.state == JourneyState::Interrupted);
        let notice = self.notice.take();
        match key.code {
            KeyCode::Up => self.move_choice(id, false),
            KeyCode::Down => self.move_choice(id, true),
            KeyCode::Enter => self.give_keyboard(id),
            KeyCode::Char('w') if key.modifiers.is_empty() => {
                self.sure = Some((Ends::Tab(id), true));
            }
            KeyCode::Char('a') if key.modifiers.is_empty() => self.open_answer(id),
            KeyCode::Char('f') if key.modifiers.is_empty() => self.end_stop(id, Ends::Try),
            KeyCode::Char('x') if key.modifiers.is_empty() => self.end_stop(id, Ends::Stop),
            KeyCode::Char('y') if key.modifiers.is_empty() && interrupted => {
                return Action::CarryOn { journey: id };
            }
            KeyCode::Char('d') if key.modifiers.is_empty() && interrupted => {
                self.sure = Some((Ends::Journey(id), true));
            }
            KeyCode::Esc => self.selected = Selected::Main,
            _ => self.notice = notice,
        }
        Action::Nothing
    }

    pub fn paste(&mut self, text: &str) -> Action {
        if let Some(cli) = self.keyboard {
            let clean: String = text.chars().filter(|c| *c != '\x1b').collect();
            let bytes = [b"\x1b[200~".as_slice(), clean.as_bytes(), b"\x1b[201~"].concat();
            return Action::Type { cli, bytes };
        }
        if let Some((_, answer)) = &mut self.answering {
            answer.extend(text.chars().filter(|c| !c.is_control()));
            return Action::Nothing;
        }
        if self.selected == Selected::Main && self.quitting.is_none() {
            Action::Pass
        } else {
            Action::Nothing
        }
    }

    pub fn render(&self, area: Rect, buf: &mut Buffer, theme: &Theme, now_ms: u64) {
        super::draw::render(self, area, buf, theme, now_ms);
    }
}
