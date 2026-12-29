use std::cell::Cell;
use std::collections::{BTreeMap, BTreeSet};

use busfactory_core::live::{
    needs_person, telemetry, Caps, Change, CliState, Journey, JourneyEvent, Registry, Screen,
};
use busfactory_core::route::host::CostSoFar;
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
pub(super) enum Sure {
    Close(Uuid),
    StopAll(Uuid),
    Retry(Uuid),
    Stop(Uuid),
    Discard(Uuid),
    GoOn(Uuid),
}

pub(super) struct Answer {
    pub(super) cli: Uuid,
    pub(super) question: String,
    pub(super) text: String,
}

pub struct Tabs {
    pub(super) registry: Registry,
    pub(super) followed: BTreeMap<Uuid, Journey>,
    pub(super) dismissed: BTreeSet<Uuid>,
    pub(super) gone: BTreeSet<Uuid>,
    pub(super) order: Vec<Uuid>,
    pub(super) selected: Selected,
    pub(super) chosen: BTreeMap<Uuid, Uuid>,
    pub(super) keyboard: Option<Uuid>,
    pub(super) sure: Option<(Sure, bool)>,
    pub(super) asked: Vec<Uuid>,
    pub(super) notice: Option<String>,
    pub(super) refused: BTreeMap<Uuid, String>,
    pub(super) stopping: BTreeSet<Uuid>,
    pub(super) screens: BTreeMap<Uuid, Screen>,
    pub(super) waiting: Vec<(Uuid, String, String)>,
    pub(super) costs: BTreeMap<Uuid, CostSoFar>,
    pub(super) answering: Option<Answer>,
    pub(super) typing: bool,
    pub(super) over: Option<Uuid>,
    pub(super) quitting: Option<(Selected, bool)>,
    quit_agreed: bool,
    pub(super) too_small: Cell<bool>,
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
            gone: BTreeSet::new(),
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
            costs: BTreeMap::new(),
            answering: None,
            typing: false,
            over: None,
            quitting: None,
            quit_agreed: false,
            too_small: Cell::new(false),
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
        match self.chosen.get(&id) {
            Some(cli) => clis.contains(cli).then_some(*cli),
            None => clis.first().copied(),
        }
    }

    pub(super) fn has_ended(&self, id: Uuid) -> bool {
        self.gone.contains(&id)
            || (self.stopping.contains(&id) && self.registry.may_close(id).is_ok())
    }

    pub(super) fn going(&self, cli: Uuid) -> bool {
        let mut all = self.registry.journeys().values();
        all.any(|journey| {
            let row = journey.clis.get(&cli);
            row.is_some_and(|row| !matches!(row.state, CliState::Ended { .. }))
        })
    }

    pub(super) fn interrupted(&self, id: Uuid) -> bool {
        !self.gone.contains(&id)
            && self
                .journey(id)
                .is_some_and(|(j, _)| j.state == JourneyState::Interrupted)
    }

    pub(super) fn why_unsent(&self, answer: &Answer) -> Option<&'static str> {
        let mut all = self.registry.journeys().values();
        let row = all.find_map(|journey| journey.clis.get(&answer.cli));
        if !self.going(answer.cli) {
            return Some("its CLI has ended");
        }
        match row.and_then(|row| row.asks.as_ref()) {
            Some(question) if *question == answer.question => None,
            Some(_) => Some("it asks something else now"),
            None => Some("it asks nothing any more"),
        }
    }

    fn go_to(&mut self, to: Selected) {
        let from = std::mem::replace(&mut self.selected, to);
        if let Selected::Journey(id) = from {
            if from != to && self.has_ended(id) {
                self.close(id);
            }
        }
        self.typing = false;
        self.notice = None;
        match to {
            Selected::Journey(id) => self.pin(id),
            Selected::Overview => self.over = None,
            Selected::Main => {}
        }
    }

    fn pin(&mut self, id: Uuid) {
        if let Some(cli) = self.chosen_cli(id) {
            self.chosen.entry(id).or_insert(cli);
        }
    }

    pub fn apply(&mut self, event: &JourneyEvent) {
        let id = event.journey;
        if matches!(event.change, Change::Closed) && self.registry.may_close(id).is_ok() {
            if let Some(last) = self.registry.journeys().get(&id) {
                self.followed.insert(id, last.clone());
                self.gone.insert(id);
            }
        }
        self.registry.apply(event);
        if matches!(event.change, Change::Started { .. }) {
            self.followed.remove(&id);
            self.gone.remove(&id);
            if !self.order.contains(&id) {
                self.order.push(id);
            }
        }
        if let Change::Asks { cli, question } = &event.change {
            if question.is_none() {
                self.asked.retain(|asked| asked != cli);
            } else if !self.asked.contains(cli) {
                self.asked.push(*cli);
            }
        }
        let asked = std::mem::take(&mut self.asked);
        self.asked = asked.into_iter().filter(|cli| self.going(*cli)).collect();
        let known: BTreeSet<&Uuid> = self
            .registry
            .journeys()
            .values()
            .flat_map(|journey| journey.clis.keys())
            .collect();
        self.screens.retain(|cli, _| known.contains(cli));
    }

    pub fn follow(&mut self, others: Vec<(Uuid, Journey)>) {
        self.dismissed
            .retain(|id| others.iter().any(|(other, _)| other == id));
        self.gone.extend(self.followed.keys());
        for (id, journey) in others {
            if self.dismissed.contains(&id) || self.registry.journeys().contains_key(&id) {
                continue;
            }
            self.gone.remove(&id);
            self.followed.insert(id, journey);
            if !self.order.contains(&id) {
                self.order.push(id);
            }
        }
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

    pub fn set_costs(&mut self, costs: BTreeMap<Uuid, CostSoFar>) {
        self.costs = costs;
    }

    pub(super) fn cannot_go_on(&self, id: Uuid) -> Option<&String> {
        self.costs.get(&id)?.refused.as_ref()
    }

    fn says_why_not(&mut self, id: Uuid) -> bool {
        let Some(why) = self.cannot_go_on(id).cloned() else {
            return false;
        };
        let spent = self.journey(id).map(|(journey, _)| journey.cost_usd());
        let spent = spent.filter(|usd| *usd > 0.0);
        let spent = spent.map_or(String::new(), |usd| {
            format!("At least ~${usd:.2} spent so far. ")
        });
        self.say(format!("It can't go on. {spent}The reason: {why}"));
        true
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
            if self.has_ended(*id) {
                title.push_str(" (ended)");
            } else if needs_person(journey) {
                title.push_str(" !");
            }
            titles.push(title);
        }
        if self.has_overview() {
            titles.push("all".to_owned());
        }
        titles
    }

    fn has_overview(&self) -> bool {
        self.order.len() > 1 || self.selected == Selected::Overview
    }

    pub fn selected(&self) -> Selected {
        self.selected
    }

    pub fn keyboard(&self) -> Option<Uuid> {
        self.keyboard
    }

    pub fn closing(&self) -> Option<Uuid> {
        match self.sure {
            Some((Sure::Close(id) | Sure::StopAll(id), _)) => Some(id),
            _ => None,
        }
    }

    pub fn keep_chosen(&self) -> bool {
        self.sure.is_some_and(|(_, keep)| keep)
    }

    fn select(&mut self, index: usize) {
        self.go_to(match index.checked_sub(1).and_then(|i| self.order.get(i)) {
            Some(id) => Selected::Journey(*id),
            None if index > 0 => Selected::Overview,
            None => Selected::Main,
        });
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
        let tabs = self.order.len() + 1 + usize::from(self.has_overview());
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
            KeyCode::Esc => {
                self.sure = None;
                self.typing = false;
            }
            KeyCode::Enter if !keep && self.too_small.get() => {}
            KeyCode::Enter => {
                self.sure = None;
                if !keep {
                    return self.end(ends);
                }
            }
            KeyCode::Char(_) => self.typing = true,
            _ => {}
        }
        Action::Nothing
    }

    fn end(&mut self, ends: Sure) -> Action {
        match ends {
            Sure::Close(journey) if self.registry.may_close(journey).is_err() => {
                self.say("It is going again, so its tab stays.".to_owned());
            }
            Sure::Close(journey) => self.close(journey),
            Sure::StopAll(journey) => {
                self.stopping.insert(journey);
                if self.registry.may_close(journey).is_err() {
                    return Action::Stop { journey };
                }
            }
            Sure::Retry(cli) | Sure::Stop(cli) if !self.going(cli) => {
                self.say("Its CLI had ended by itself, so nothing was done.".to_owned());
            }
            Sure::Retry(cli) => return Action::EndStop { cli, again: true },
            Sure::Stop(cli) => return Action::EndStop { cli, again: false },
            Sure::Discard(journey) | Sure::GoOn(journey) if !self.interrupted(journey) => {
                self.say("It is not interrupted any more, so nothing was done.".to_owned());
            }
            Sure::Discard(journey) => return Action::Discard { journey },
            Sure::GoOn(journey) => {
                if !self.says_why_not(journey) {
                    self.chosen.remove(&journey);
                    return Action::CarryOn { journey };
                }
            }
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
            KeyCode::Char(_) => self.typing = true,
            _ => {}
        }
        Action::Nothing
    }

    pub(super) fn close(&mut self, id: Uuid) {
        self.registry.apply(&JourneyEvent {
            journey: id,
            at_unix_ms: 0,
            change: Change::Closed,
        });
        self.dismissed.insert(id);
        self.followed.remove(&id);
        self.gone.remove(&id);
        self.stopping.remove(&id);
        self.chosen.remove(&id);
        self.order.retain(|tab| *tab != id);
        if self.selected == Selected::Journey(id) {
            self.selected = Selected::Main;
        }
    }

    fn move_choice(&mut self, id: Uuid, down: bool) {
        let clis = self.clis_of(id);
        let at = self
            .chosen_cli(id)
            .and_then(|cli| clis.iter().position(|c| *c == cli));
        let to = match at {
            Some(at) if down => (at + 1).min(clis.len().saturating_sub(1)),
            Some(at) => at.saturating_sub(1),
            None => 0,
        };
        if let Some(cli) = clis.get(to) {
            self.chosen.insert(id, *cli);
        }
    }

    fn give_keyboard(&mut self, id: Uuid) {
        let (Some((journey, true)), Some(cli)) = (self.journey(id), self.chosen_cli(id)) else {
            return self.say(NOT_HERE.to_owned());
        };
        let Some(row) = journey.clis.get(&cli) else {
            return;
        };
        if matches!(row.state, CliState::Idle | CliState::Waiting { .. }) {
            self.keyboard = Some(cli);
            return;
        }
        let why = if self.going(cli) {
            "works. It takes the keyboard when it is idle or waits, and a answers a question."
        } else {
            "has ended. Up and Down choose one that is going."
        };
        self.say(format!("The CLI of {} {why}", row.stop));
    }

    fn open_answer(&mut self, id: Uuid) {
        let Some((journey, true)) = self.journey(id) else {
            return self.say(NOT_HERE.to_owned());
        };
        let asks = |cli: &&Uuid| journey.clis.get(cli).is_some_and(|c| c.asks.is_some());
        let chosen = self.chosen.get(&id).filter(asks);
        let cli = chosen.or(self.asked.iter().find(asks)).copied();
        let asked = cli.and_then(|cli| Some((cli, journey.clis.get(&cli)?.asks.clone()?)));
        match asked {
            Some((cli, question)) => {
                self.chosen.insert(id, cli);
                self.answering = Some(Answer {
                    cli,
                    question,
                    text: String::new(),
                });
            }
            None => self.say(
                "This journey asks you nothing now. Ctrl+] gives the keyboard to a CLI that is idle or waits."
                    .to_owned(),
            ),
        }
    }

    fn write_answer(&mut self, key: KeyEvent) -> Action {
        let Some(answer) = &mut self.answering else {
            return Action::Nothing;
        };
        match key.code {
            KeyCode::Char(c) if !key.modifiers.contains(KeyModifiers::CONTROL) => {
                answer.text.push(c);
            }
            KeyCode::Backspace => {
                answer.text.pop();
            }
            KeyCode::Esc => self.answering = None,
            KeyCode::Enter => {
                let Some(answer) = self.answering.take() else {
                    return Action::Nothing;
                };
                if self.why_unsent(&answer).is_some() {
                    self.typing = true;
                } else if answer.text.trim().is_empty() {
                    self.answering = Some(answer);
                } else {
                    return Action::Answer {
                        cli: answer.cli,
                        text: answer.text,
                    };
                }
            }
            _ => {}
        }
        Action::Nothing
    }

    fn end_stop(&mut self, id: Uuid, ends: fn(Uuid) -> Sure) {
        let (Some((journey, true)), Some(cli)) = (self.journey(id), self.chosen_cli(id)) else {
            return self.say(NOT_HERE.to_owned());
        };
        match journey.clis.get(&cli) {
            Some(row) if matches!(row.state, CliState::Ended { .. }) => {
                let stop = row.stop.clone();
                self.typing = true;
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
        let to = match (key.code, at) {
            (KeyCode::Up, at) => at.map_or(0, |at| at.saturating_sub(1)),
            (KeyCode::Down, at) => at.map_or(0, |at| (at + 1).min(rows.len().saturating_sub(1))),
            (KeyCode::Enter, Some(at)) => {
                let (id, cli) = rows[at];
                self.chosen.insert(id, cli);
                return self.go_to(Selected::Journey(id));
            }
            (KeyCode::Esc, _) => return self.go_to(Selected::Main),
            (KeyCode::Char(_), _) => {
                self.typing = true;
                return;
            }
            _ => return,
        };
        self.over = rows.get(to).map(|(_, cli)| *cli);
    }

    pub(super) fn overview_row(&self, rows: &[(Uuid, Uuid)]) -> Option<usize> {
        match self.over {
            Some(over) => rows.iter().position(|(_, cli)| *cli == over),
            None => (!rows.is_empty()).then_some(0),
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
        if self.quitting.is_some() {
            return self.answer_quit(key);
        }
        if let Some(cli) = self.keyboard {
            if is_ctrl_close_bracket(key) {
                self.keyboard = None;
                return Action::Nothing;
            }
            if !self.going(cli) {
                return Action::Nothing;
            }
            return encode(key).map_or(Action::Nothing, |bytes| Action::Type { cli, bytes });
        }
        if on_journey && key.modifiers == KeyModifiers::CONTROL && key.code == KeyCode::Char('c') {
            let shown = match self.selected {
                Selected::Journey(id) => Some(id),
                _ => self.order.first().copied(),
            };
            let Some(id) = shown else {
                return Action::Pass;
            };
            self.open_quit(id);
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
        if on_journey && self.typing {
            match key.code {
                KeyCode::Up | KeyCode::Down => self.typing = false,
                _ if is_ctrl_close_bracket(key) => self.typing = false,
                KeyCode::Esc => {
                    self.typing = false;
                    self.notice = None;
                    return Action::Nothing;
                }
                _ => return Action::Nothing,
            }
        }
        let id = match self.selected {
            Selected::Main => return Action::Pass,
            Selected::Overview => {
                self.overview_key(key);
                return Action::Nothing;
            }
            Selected::Journey(id) => id,
        };
        self.pin(id);
        let interrupted = self.interrupted(id);
        let notice = self.notice.take();
        let plain = key.modifiers.is_empty();
        match key.code {
            _ if is_ctrl_close_bracket(key) => self.give_keyboard(id),
            KeyCode::Up => self.move_choice(id, false),
            KeyCode::Down => self.move_choice(id, true),
            KeyCode::Enter => self.say(
                "Enter does nothing here. Ctrl+] gives the keyboard to the chosen CLI.".to_owned(),
            ),
            KeyCode::Char('w') if plain => {
                let going = self.registry.may_close(id).is_err();
                let ends = if going {
                    Sure::StopAll(id)
                } else {
                    Sure::Close(id)
                };
                self.sure = Some((ends, true));
            }
            KeyCode::Char('a') if plain => self.open_answer(id),
            KeyCode::Char('f') if plain => self.end_stop(id, Sure::Retry),
            KeyCode::Char('x') if plain => self.end_stop(id, Sure::Stop),
            KeyCode::Char('y') if plain && interrupted => {
                if !self.says_why_not(id) {
                    self.sure = Some((Sure::GoOn(id), true));
                }
            }
            KeyCode::Char('d') if plain && interrupted => {
                self.sure = Some((Sure::Discard(id), true));
            }
            KeyCode::Esc => self.go_to(Selected::Main),
            KeyCode::Char(_) => {
                self.typing = true;
                self.notice = notice;
            }
            _ => self.notice = notice,
        }
        Action::Nothing
    }

    pub fn paste(&mut self, text: &str) -> Action {
        if self.quitting.is_some() {
            return Action::Nothing;
        }
        if let Some(cli) = self.keyboard {
            if !self.going(cli) {
                return Action::Nothing;
            }
            let clean: String = text.chars().filter(|c| *c != '\x1b').collect();
            let bytes = [b"\x1b[200~".as_slice(), clean.as_bytes(), b"\x1b[201~"].concat();
            return Action::Type { cli, bytes };
        }
        if let Some(answer) = &mut self.answering {
            let text = text.trim_end_matches(['\r', '\n']).replace("\r\n", "\n");
            let breaks = text.chars().map(|c| match c {
                '\r' | '\n' => ' ',
                c => c,
            });
            answer.text.extend(breaks.filter(|c| !c.is_control()));
            return Action::Nothing;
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
