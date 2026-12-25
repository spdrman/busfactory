use busfactory_graph::{Snapshot, Value};

use super::SCHEMA_VERSION;

pub fn version_of(snap: &Snapshot) -> i64 {
    match snap.inputs.get(SCHEMA_VERSION) {
        Some(Value::I64(n)) => *n,
        _ => 1,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::state::SCHEMA;
    use indexmap::IndexMap;

    fn snap(version: Option<i64>) -> Snapshot {
        let mut inputs = IndexMap::new();
        if let Some(v) = version {
            inputs.insert(SCHEMA_VERSION.into(), Value::I64(v));
        }
        Snapshot { now: 7, inputs }
    }

    #[test]
    fn the_current_version_is_read_back_and_a_missing_one_is_version_1() {
        assert_eq!(version_of(&snap(None)), 1);
        assert_eq!(version_of(&snap(Some(SCHEMA))), SCHEMA);
    }
}
