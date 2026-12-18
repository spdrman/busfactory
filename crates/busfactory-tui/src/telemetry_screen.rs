use std::sync::Arc;

use busfactory_core::KeyEvent;
use ratatui::buffer::Buffer;
use ratatui::layout::Rect;
use tokio::sync::mpsc;

use crate::telemetry::{Filter, Planned, Row, Telemetry};
use crate::telemetry_host::{Host, Runner};

#[derive(Debug)]
pub enum Effect {
    Close,
    Scan,
    ResetBaseline,
    Delete {
        snapshot: Box<Telemetry>,
        plan: Vec<Planned>,
        include_in_flight: bool,
    },
    Move {
        host: String,
        path: String,
    },
}

#[derive(Debug)]
pub enum Update {
    Scanned(Vec<Row>),
    Baselined(Vec<Row>),
    Deleted(Box<Telemetry>),
    Moved {
        host: String,
        path: String,
        result: Result<String, String>,
    },
    Failed(String),
}

#[derive(Default)]
pub struct TelemetryScreen {
    pub t: Telemetry,
    pub filter: Filter,
    pub cursor: usize,
    pub plan: Option<Vec<Planned>>,
    pub include_in_flight: bool,
    pub status: String,
    pub busy: bool,
    pub now_ms: u64,
    rev: u64,
}

impl TelemetryScreen {
    pub fn rev(&self) -> u64 {
        unimplemented!()
    }

    pub fn tick(&mut self, _now_ms: u64) {
        unimplemented!()
    }

    pub fn apply(&mut self, _update: Update) {
        unimplemented!()
    }

    pub fn key(&mut self, _ev: KeyEvent) -> Option<Effect> {
        unimplemented!()
    }
}

pub fn render(_buf: &mut Buffer, _full: Rect, _s: &TelemetryScreen) {
    unimplemented!()
}

pub struct Link {
    pub updates: mpsc::UnboundedReceiver<Update>,
    requests: mpsc::UnboundedSender<Effect>,
}

impl Link {
    pub fn send(&self, effect: Effect) {
        let _ = self.requests.send(effect);
    }
}

pub fn spawn(_hosts: Vec<Host>, _runner: Arc<dyn Runner>, _cwds: Vec<String>) -> Link {
    unimplemented!()
}
