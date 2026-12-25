//! #515: a file without connections is a chain whatever `parent` says, and `validate` says so.

use busfactory_core::route::validate;
use busfactory_core::DriverName;

/// The warnings about stops not running side by side; any other warning is left out.
fn chain_warnings(text: &str) -> Vec<String> {
    let roster = ["general", "plan"].map(|n| DriverName::new(n).unwrap());
    let v = validate(text, "t", &roster);
    assert!(v.ok, "{v:?}");
    v.warnings
        .into_iter()
        .filter(|w| w.message.contains("[[connection]]"))
        .map(|w| w.message)
        .collect()
}

/// A `plan` stop and `lanes` stops that name it as their parent.
fn lanes(lanes: usize, extra: &str) -> String {
    let mut text = "[[stop]]\ndriver = \"plan\"\nprompt = \"{{input}}\"\n".to_owned();
    for i in 1..=lanes {
        text.push_str(&format!(
            "\n[[stop]]\nid = \"lane{i}\"\ndriver = \"general\"\nparent = \"plan\"\noutput = \"none\"\n{extra}prompt = \"lane {i}\"\n"
        ));
    }
    text
}

fn connections(pairs: &[(&str, &str)]) -> String {
    pairs
        .iter()
        .map(|(from, to)| format!("\n[[connection]]\nfrom = \"{from}\"\nto = \"{to}\"\n"))
        .collect()
}

const PARALLEL: &str = "\n[limits]\nmax_parallel = 13\n";

#[test]
fn j515_max_parallel_on_a_file_without_connections_is_a_warning() {
    let text = "[[stop]]\ndriver = \"plan\"\nprompt = \"a\"\n\n[[stop]]\ndriver = \"general\"\nprompt = \"{{prev.summary}}\"\n";
    let w = chain_warnings(&format!("{text}{PARALLEL}"));
    assert_eq!(w.len(), 1, "{w:?}");
    assert!(w[0].contains("max_parallel = 13"), "{w:?}");
    assert!(w[0].contains("one after another"), "{w:?}");
}

#[test]
fn j515_max_parallel_on_connections_that_form_one_line_is_a_warning() {
    let text = lanes(2, "") + &connections(&[("plan", "lane1"), ("lane1", "lane2")]) + PARALLEL;
    let w = chain_warnings(&text);
    assert_eq!(w.len(), 1, "{w:?}");
    assert!(w[0].contains("max_parallel = 13"), "{w:?}");
}

#[test]
fn j515_three_stops_under_one_parent_without_connections_is_a_warning() {
    let w = chain_warnings(&lanes(3, ""));
    assert_eq!(w.len(), 1, "{w:?}");
    assert!(w[0].contains("3 stops have parent `plan`"), "{w:?}");
    assert!(w[0].contains("one after another"), "{w:?}");
    assert!(w[0].contains("from `plan` to each"), "{w:?}");
    // Connections alone still run one at a time.
    assert!(w[0].contains("max_parallel"), "{w:?}");
}

#[test]
fn j515_the_file_from_the_report_gets_one_warning_not_two() {
    let w = chain_warnings(&(lanes(26, "") + PARALLEL));
    assert_eq!(w.len(), 1, "{w:?}");
    assert!(w[0].contains("26 stops have parent `plan`"), "{w:?}");
    assert!(w[0].contains("max_parallel = 13"), "{w:?}");
}

#[test]
fn j515_stops_that_can_run_side_by_side_give_no_warning() {
    let fan_out = connections(&[("plan", "lane1"), ("plan", "lane2"), ("plan", "lane3")]);
    for text in [lanes(3, "") + &fan_out + PARALLEL, lanes(3, "") + &fan_out] {
        let w = chain_warnings(&text);
        assert!(w.is_empty(), "{text}\n{w:?}");
    }
}

#[test]
fn j515_a_plain_chain_gives_no_warning() {
    for text in [
        lanes(2, ""),
        lanes(2, "") + "\n[limits]\nmax_parallel = 1\n",
    ] {
        let w = chain_warnings(&text);
        assert!(w.is_empty(), "{text}\n{w:?}");
    }
}

#[test]
fn j515_native_subagents_under_one_parent_are_not_counted() {
    // They run inside their parent's process, not in the chain.
    let text = lanes(3, "runtime = \"cli.claude\"\nmode = \"native\"\n").replacen(
        "driver = \"plan\"\n",
        "driver = \"plan\"\nruntime = \"cli.claude\"\n",
        1,
    );
    let w = chain_warnings(&text);
    assert!(w.is_empty(), "{w:?}");
}
