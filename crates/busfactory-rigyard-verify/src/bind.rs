use busfactory_rigyard_journal::Journal;

use crate::bundle::Bundle;
use crate::facts::Facts;
use crate::run::RunRecord;
use crate::Result;

pub fn bind(
    _journal: &mut Journal,
    _record: &RunRecord,
    _folder: &str,
    _facts: &Facts,
    _principal: &str,
    _now_ms: u64,
) -> Result<Bundle> {
    todo!()
}
