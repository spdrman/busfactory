//! Two recorded runs side by side for the UI (#314): `busfactory-trace`'s comparison (#294), turned into
//! rows of cells. A cell nobody recorded is `missing` and says why, so it never reads as a zero.

use std::collections::BTreeSet;
use std::path::Path;

use busfactory_trace::compare::{
    compare_runs, evaluation_file, metric_text, verdict_line, Known, RunInput, RunSide,
};
use busfactory_trace::replay::provenance;
use busfactory_trace::view::clean;
use busfactory_trace::Metric;

use crate::*;

/// Trace text on its way to the UI: redacted again, controls written out, cut.
pub(crate) fn cell(text: &str, missing: bool) -> CellDto {
    CellDto {
        text: clean(&busfactory_trace::Redactor::new().redact(text), 400),
        missing,
    }
}

fn known(k: &Known<String>) -> CellDto {
    match k {
        Known::Value(v) => cell(v, false),
        Known::Gap(why) => cell(why, true),
    }
}

fn metric(m: &Metric) -> CellDto {
    cell(&metric_text(m), m.value.is_none())
}

fn row(name: &str, a: CellDto, b: CellDto) -> CompareRowDto {
    CompareRowDto {
        name: clean(name, 160),
        a,
        b: Some(b),
        change: None,
        verdict: None,
    }
}

/// The provenance of the run in `dir`, beside that of `other` when there is one.
pub(crate) fn provenance_rows(dir: &Path, other: Option<&Path>) -> Vec<CompareRowDto> {
    let b = other.map(provenance);
    provenance(dir)
        .iter()
        .enumerate()
        .map(|(i, (name, a))| CompareRowDto {
            name: name.clone(),
            a: known(a),
            b: b.as_ref().map(|b| known(&b[i].1)),
            change: None,
            verdict: None,
        })
        .collect()
}

/// What the two evaluation results allow anyone to say, with `a` as the baseline. Without one for
/// each run nothing here speaks of correctness, and a candidate that failed a check gains nothing
/// by being quicker or cheaper. Scoring stays in #293: this only reads its verdicts.
fn claim(a: &RunSide, b: &RunSide) -> String {
    let text = match (&a.quality, &b.quality) {
        (Known::Gap(_), Known::Gap(_)) => "No evaluation result for either run, so nothing here says either one is correct. Quicker or cheaper is not better by itself.".into(),
        (Known::Value(_), Known::Gap(_)) => "Only the baseline has an evaluation result, so the candidate cannot be judged against it.".into(),
        (Known::Gap(_), Known::Value(_)) => "Only the candidate has an evaluation result, so it cannot be judged against the baseline.".into(),
        (Known::Value(x), Known::Value(y)) if (&x.suite, &x.case_id) != (&y.suite, &y.case_id) => {
            format!("The two runs were evaluated on different cases ({} and {}), so their results do not compare.", x.case_id, y.case_id)
        }
        (Known::Value(_), Known::Value(y)) if y.verdict != "pass" => format!(
            "The candidate did not pass case {} (verdict {}: {} failed, {} not run), so no gain in time or cost counts.",
            y.case_id, y.verdict, y.checks_failed, y.checks_not_run
        ),
        (Known::Value(x), Known::Value(y)) if x.verdict != "pass" => format!(
            "The candidate passed case {} and the baseline did not. One run each says nothing about how often that holds.",
            y.case_id
        ),
        (Known::Value(_), Known::Value(y)) => format!(
            "Both runs passed case {}. One run each says nothing about how often that holds.",
            y.case_id
        ),
    };
    cell(&text, false).text
}

pub(crate) fn compare(root: &Path, a: &str, b: &str) -> Result<ComparisonDto, BridgeError> {
    let (ra, rb) = (load(root, a)?, load(root, b)?);
    let (ea, eb) = (
        evaluation_file(&ra.dir, &ra.events),
        evaluation_file(&rb.dir, &rb.events),
    );
    let c = compare_runs(
        &RunInput {
            id: a,
            rec: &ra,
            result: ea.as_ref().ok().and_then(Option::as_ref),
        },
        &RunInput {
            id: b,
            rec: &rb,
            result: eb.as_ref().ok().and_then(Option::as_ref),
        },
    );

    let partial = |s: &RunSide| s.corrupt_lines > 0 || s.torn_bytes > 0 || s.unsupported_schema > 0;
    let mut caveats: Vec<String> = [("a", &c.a), ("b", &c.b)]
        .iter()
        .filter(|(_, s)| partial(s))
        .map(|(label, s)| {
            format!(
                "run {label} was read only in part ({} corrupt lines, {} torn bytes, {} lines of another schema), so its counts are partial",
                s.corrupt_lines, s.torn_bytes, s.unsupported_schema
            )
        })
        .collect();
    let whole = caveats.is_empty();
    for (label, e) in [("a", &ea), ("b", &eb)] {
        if let Err(why) = e {
            caveats.push(cell(&format!("run {label}: evaluation refused, {why}"), false).text);
        }
    }
    // A count read from a whole trace is a real number, zero included.
    let count = |name: &str, x: usize, y: usize| {
        let mut r = row(
            name,
            cell(&x.to_string(), false),
            cell(&y.to_string(), false),
        );
        r.change = Some(if whole {
            cell(&format!("{:+}", y as i64 - x as i64), false)
        } else {
            cell("a trace was read only in part", true)
        });
        r
    };
    let both = |name: &str, f: &dyn Fn(&RunSide) -> CellDto| row(name, f(&c.a), f(&c.b));
    let section = |title: &str, rows| CompareSectionDto {
        title: title.to_owned(),
        rows,
    };

    let outcome = vec![
        both("state", &|s| cell(&wire(s.state), false)),
        count("attempts", c.a.attempts, c.b.attempts),
        count("attempts failed", c.a.attempts_failed, c.b.attempts_failed),
        both("evaluation", &|s| match &s.quality {
            Known::Value(q) => cell(
                &format!(
                    "{}: {} passed, {} failed, {} not run",
                    q.verdict, q.checks_passed, q.checks_failed, q.checks_not_run
                ),
                false,
            ),
            Known::Gap(why) => cell(why, true),
        }),
        both("worktree diff", &|s| known(&s.worktree_diff)),
    ];
    let mut topology = vec![
        count("drivers", c.a.drivers, c.b.drivers),
        count("deepest delegation", c.a.depth, c.b.depth),
    ];
    for (i, level) in ["observed", "correlated", "inferred", "unavailable"]
        .iter()
        .enumerate()
    {
        topology.push(count(&format!("{level} edges"), c.a.edges[i], c.b.edges[i]));
    }
    topology.push(count("gaps", c.a.gaps, c.b.gaps));
    let measures = c
        .deltas
        .iter()
        .map(|d| {
            let mut r = row(&d.metric, metric(&d.a), metric(&d.b));
            r.change = Some(match &d.change {
                Known::Value(v) => cell(&format!("{:+}", (v * 1e6).round() / 1e6), false),
                Known::Gap(why) => cell(why, true),
            });
            r
        })
        .collect();
    let mut tools = vec![
        count("tool calls", c.a.tools.total, c.b.tools.total),
        count("completed", c.a.tools.completed, c.b.tools.completed),
        count("failed", c.a.tools.failed, c.b.tools.failed),
        count("never reported back", c.a.tools.unknown, c.b.tools.unknown),
    ];
    let names: BTreeSet<&String> =
        c.a.tools
            .by_name
            .keys()
            .chain(c.b.tools.by_name.keys())
            .collect();
    for name in names {
        let n = |s: &RunSide| s.tools.by_name.get(name).copied().unwrap_or(0);
        tools.push(count(&format!("calls of {name}"), n(&c.a), n(&c.b)));
    }
    let environment = c
        .environment
        .iter()
        .map(|e| {
            let mut r = row(&e.name, known(&e.a), known(&e.b));
            r.verdict = Some(wire(e.verdict));
            r
        })
        .collect();

    // Connection decisions (Jev, #288) side by side, in the order each run made them.
    let decisions = |s: &RunSide| match &s.routing {
        Known::Value(rows) => rows
            .iter()
            .take(100)
            .map(|r| {
                let fields: Vec<String> =
                    r.fields.iter().map(|(k, v)| format!("{k}={v}")).collect();
                cell(&format!("{}: {}", wire(r.origin), fields.join(" ")), false)
            })
            .collect(),
        Known::Gap(why) => vec![cell(why, true)],
    };
    let (da, db): (Vec<_>, Vec<_>) = (decisions(&c.a), decisions(&c.b));
    let none = || cell("no decision at this stop", true);
    let routing = (0..da.len().max(db.len()))
        .map(|i| {
            row(
                &format!("decision {}", i + 1),
                da.get(i).cloned().unwrap_or_else(none),
                db.get(i).cloned().unwrap_or_else(none),
            )
        })
        .collect();

    Ok(ComparisonDto {
        a: clean(a, 160),
        b: clean(b, 160),
        verdict: clean(&verdict_line(&c.comparable), 400),
        claim: claim(&c.a, &c.b),
        sections: vec![
            section("Outcome", outcome),
            section("Graph topology", topology),
            section("Routing", routing),
            section("Duration, tokens and cost", measures),
            section("Tools", tools),
            section("Environment", environment),
            section("Provenance", provenance_rows(&ra.dir, Some(&rb.dir))),
        ],
        caveats,
    })
}
