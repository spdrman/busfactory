use std::collections::BTreeMap;
use std::path::Path;

use serde::Serialize;

use crate::error::Result;
use crate::journal::Journal;

pub const DEPOT_BASELINE: u32 = 100;

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize)]
pub struct ImportReport {
    pub source: String,
    pub depot_journal_version: u32,
    pub passengers_in: u32,
    pub trips_in: u32,
    pub trips_with_report_in: u32,
    pub trips_by_state: BTreeMap<String, u32>,
    pub jobs_out: u32,
    pub attempts_out: u32,
    pub receipts_out: u32,
    pub already_imported: u32,
    pub downgraded_to_unknown: u32,
    pub receipts_by_class: BTreeMap<String, u32>,
    pub not_imported_rows: BTreeMap<String, u64>,
    pub refused: Vec<String>,
}

impl Journal {
    pub fn import_depot(&mut self, _depot_journal: &Path, _now_ms: u64) -> Result<ImportReport> {
        todo!("RY-04")
    }
}
