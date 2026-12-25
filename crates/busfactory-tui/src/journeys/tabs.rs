use std::collections::{BTreeMap, BTreeSet};

use busfactory_core::live::{Journey, JourneyEvent, Registry, Screen};
use crossterm::event::KeyEvent;
use ratatui::buffer::Buffer;
use ratatui::layout::Rect;
use uuid::Uuid;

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
        todo!()
    }
}

impl Tabs {
    pub fn apply(&mut self, event: &JourneyEvent) {
        let _ = event;
        todo!()
    }

    pub fn follow(&mut self, others: Vec<(Uuid, Journey)>) {
        let _ = others;
        todo!()
    }

    pub fn set_screen(&mut self, cli: Uuid, screen: Screen) {
        let _ = (cli, screen);
        todo!()
    }

    pub fn journeys(&self) -> Vec<(Uuid, &Journey)> {
        todo!()
    }

    pub fn titles(&self) -> Vec<String> {
        todo!()
    }

    pub fn selected(&self) -> Selected {
        todo!()
    }

    pub fn keyboard(&self) -> Option<Uuid> {
        todo!()
    }

    pub fn closing(&self) -> Option<Uuid> {
        todo!()
    }

    pub fn keep_chosen(&self) -> bool {
        todo!()
    }

    pub fn key(&mut self, key: KeyEvent) -> Action {
        let _ = key;
        todo!()
    }

    pub fn paste(&mut self, text: &str) -> Action {
        let _ = text;
        todo!()
    }

    pub fn render(&self, area: Rect, buf: &mut Buffer, theme: &Theme, now_ms: u64) {
        super::draw::render(self, area, buf, theme, now_ms);
    }
}
