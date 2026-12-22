//! #500: a step marked `output = "none"` ends a branch on purpose, so it is not a leaf nobody reads.

use busfactory_core::workflow::distribution::distribution;
use busfactory_core::workflow::Output;
use serde_json::json;

#[test]
fn j500_a_step_with_output_none_is_not_counted_among_the_leaves_nobody_reads() {
    let step = |key: &str, output: Output| json!({ "key": key, "agent": "plan", "runtime": "busfactory", "output": output });
    let plan = json!({
        "steps": [step("a", Output::Summary), step("b", Output::None), step("c", Output::Summary)],
        "edges": [
            { "from": "a", "to": "b", "kind": "sequence" },
            { "from": "a", "to": "c", "kind": "sequence" },
        ],
    });
    let d = distribution(&plan);
    assert_eq!(
        d["leaves_unread"],
        json!({ "count": 1, "steps": ["c"] }),
        "{d}"
    );
}
