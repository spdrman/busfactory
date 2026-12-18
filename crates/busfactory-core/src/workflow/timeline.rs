use serde_json::Value;

use super::durable::Record;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Kind {
    Queue,
    Gate,
    Run,
}

#[derive(Clone, PartialEq, Eq, Debug)]
pub struct Segment {
    pub kind: Kind,
    pub attempt: u32,
    pub start_ms: u64,
    pub end_ms: u64,
    pub open: bool,
    pub failed: bool,
}

#[derive(Clone, PartialEq, Eq, Debug)]
pub struct Row {
    pub step: String,
    pub critical: bool,
    pub segments: Vec<Segment>,
}

#[derive(Clone, PartialEq, Eq, Debug)]
pub struct Totals {
    pub wall_ms: u64,
    pub step_ms: u64,
    pub parallel: u32,
    pub widest: u32,
}

#[derive(Clone, PartialEq, Eq, Debug)]
pub struct Timeline {
    pub rows: Vec<Row>,
    pub totals: Totals,
}

pub fn build(_plan: &Value, _records: &[Record], _now_ms: Option<u64>) -> Result<Timeline, String> {
    Ok(Timeline {
        rows: Vec::new(),
        totals: Totals {
            wall_ms: 0,
            step_ms: 0,
            parallel: 0,
            widest: 0,
        },
    })
}
