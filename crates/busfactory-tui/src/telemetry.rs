//! The telemetry screen (#555).

use std::collections::{BTreeMap, BTreeSet};

use ratatui::buffer::Buffer;
use ratatui::layout::Rect;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind {
    File,
    Dir,
    Worktree,
    DockerVolume,
    DockerImage,
    DockerContainer,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Row {
    pub host: String,
    pub path: String,
    pub kind: Kind,
    pub bytes: u64,
    pub created_ms: u64,
    pub touched_ms: u64,
    pub session: Option<String>,
    pub session_cwd: bool,
    pub container_in_use: bool,
    pub retained: bool,
    pub error: Option<String>,
}

#[derive(Clone, Debug, Default)]
pub struct Filter {
    pub host: Option<String>,
    pub kind: Option<Kind>,
    pub min_age_ms: Option<u64>,
    pub session: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Planned {
    pub host: String,
    pub path: String,
    pub bytes: u64,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Deletion {
    pub host: String,
    pub path: String,
    pub bytes: u64,
    pub at_ms: u64,
}

pub trait Remover {
    fn remove(&mut self, host: &str, path: &str, kind: Kind) -> Result<(), String>;
}

#[derive(Default)]
pub struct Telemetry {
    pub rows: Vec<Row>,
    pub log: Vec<Deletion>,
    baseline: BTreeSet<(String, String)>,
}

impl Row {
    pub fn in_flight(&self, now_ms: u64) -> bool {
        unimplemented!()
    }
}

impl Telemetry {
    pub fn scan(&mut self, found: Vec<Row>) {
        unimplemented!()
    }

    pub fn reset_baseline(&mut self, found: &[Row]) {
        unimplemented!()
    }

    pub fn visible(&self, filter: &Filter, now_ms: u64) -> Vec<&Row> {
        unimplemented!()
    }

    pub fn totals(&self) -> BTreeMap<String, u64> {
        unimplemented!()
    }

    pub fn set_retained(&mut self, keys: &[(String, String)], retained: bool) {
        unimplemented!()
    }

    pub fn dry_run(&self, now_ms: u64, include_in_flight: bool) -> Vec<Planned> {
        unimplemented!()
    }

    pub fn delete_pass(
        &mut self,
        plan: &[Planned],
        now_ms: u64,
        include_in_flight: bool,
        remover: &mut dyn Remover,
    ) -> usize {
        unimplemented!()
    }
}

pub fn render(buf: &mut Buffer, area: Rect, t: &Telemetry, filter: &Filter, now_ms: u64) {
    unimplemented!()
}
