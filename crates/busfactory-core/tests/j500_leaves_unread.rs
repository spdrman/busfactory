//! #500: a stop marked `output = "none"` ends a branch on purpose, so it is not a leaf nobody reads.

use busfactory_core::route::distribution::distribution;
use busfactory_core::route::Output;
use serde_json::json;

#[test]
fn j500_a_stop_with_output_none_is_not_counted_among_the_leaves_nobody_reads() {
    let stop = |key: &str, output: Output| json!({ "key": key, "driver": "plan", "runtime": "busfactory", "output": output });
    let plan = json!({
        "stops": [stop("a", Output::Summary), stop("b", Output::None), stop("c", Output::Summary)],
        "connections": [
            { "from": "a", "to": "b", "kind": "sequence" },
            { "from": "a", "to": "c", "kind": "sequence" },
        ],
    });
    let d = distribution(&plan);
    assert_eq!(
        d["leaves_unread"],
        json!({ "count": 1, "stops": ["c"] }),
        "{d}"
    );
}
