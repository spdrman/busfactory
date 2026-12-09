//! Diagnostics (#315): #293's suggestions from `busfactory-trace`, worded for the UI, each with the
//! recorded events behind it. Only reads: there is no command that applies one.

use busfactory_trace::compare::evaluation_file;
use busfactory_trace::eval::Verdict;
use busfactory_trace::suggest::{suggest_events, Basis, Category, Direction, Label};

use super::{page, Run};
use crate::compare::cell;
use crate::*;

/// The most suggestions in one reply and the most evidence rows under each.
const MAX_SUGGESTIONS: usize = 50;
const MAX_EVIDENCE: usize = 20;
const NOTE: &str = "These are read from the recording. Nothing is changed or run, and no saving is projected. To try one, make the change in a copy of your workflow, run it, and compare that run against this one as the baseline.";

impl Run {
    pub(super) fn diagnose(&self, run: &str) -> Reply {
        let text = |t: &str| cell(t, false).text;
        let (safe, mut evaluation) = match evaluation_file(&self.dir, &self.events) {
            Ok(None) => (false, "No evaluation result for this run, so nothing here says its output is correct. An evaluation.json in the run's directory records one.".to_owned()),
            Err(why) => (false, format!("The evaluation result was refused, so nothing here says this run is correct: {why}")),
            Ok(Some(r)) => {
                let safe = r.verdict == Verdict::Pass && r.value("permission_denials") == Some(0.0);
                let said = if safe {
                    format!("Evaluation of case {}: passed its checks with no permission denied.", r.case_id)
                } else {
                    format!("Evaluation of case {}: verdict {}. This run failed or did not finish a check, or had a permission denied, so do not copy what it did.", r.case_id, wire(r.verdict))
                };
                (safe, said)
            }
        };
        let gaps = self.projector.so_far().gaps.len();
        if gaps > 0 {
            evaluation.push_str(&format!(
                " The trace has {gaps} gaps, so counts may be low."
            ));
        }
        let found = suggest_events(&self.events, safe);
        let suggestions = found
            .iter()
            .take(MAX_SUGGESTIONS)
            .map(|s| {
                let (title, limitation) = match s.category {
                    Category::RepeatedSearch => ("Repeated searches", "The trace holds no tool input, so these may be different searches."),
                    Category::RepeatedFailure => ("Repeated tool failures", "The trace does not say why the calls failed."),
                    Category::UnusedDelegation => ("A delegation with no tool call", "A child can do useful work with no tool call, by reasoning over what it was handed."),
                    Category::SerializableDelegation => ("Delegations one after another", "The trace does not say whether the tasks depend on each other."),
                    Category::StalledTool => ("Tool calls that never reported back", "A missing end can also be an event the vendor never showed."),
                };
                let label = match s.label {
                    Label::Recommendation => "Recommendation",
                    Label::Hypothesis => "Hypothesis, untested",
                };
                let basis = match s.basis {
                    Basis::Evidence => "counted from recorded events",
                    Basis::Heuristic => "only suggested by the events, not shown by them",
                };
                let direction = match s.direction {
                    Direction::FewerToolCalls => "fewer tool calls",
                    Direction::FewerFailures => "fewer failures",
                    Direction::FewerDelegations => "fewer delegations",
                    Direction::LessWallTime => "less wall time",
                };
                SuggestionDto {
                    id: format!("{}:{}", wire(s.category), s.trace_event_ids[0]),
                    title: title.into(),
                    observation: text(&s.observation),
                    suggestion: text(&s.suggestion),
                    direction: direction.into(),
                    confidence: format!("{label}: {basis}."),
                    limitation: limitation.into(),
                    evidence: s
                        .trace_event_ids
                        .iter()
                        .filter_map(|id| {
                            let at = self.events.binary_search_by_key(id, |e| e.event_id);
                            Some(page::row(&self.events[at.ok()?]))
                        })
                        .take(MAX_EVIDENCE)
                        .collect(),
                    evidence_total: s.trace_event_ids.len() as u32,
                }
            })
            .collect();
        Reply::Diagnostics {
            diagnostics: DiagnosticsDto {
                run: run.to_owned(),
                evaluation: text(&evaluation),
                note: NOTE.into(),
                suggestions,
                total: found.len() as u32,
            },
        }
    }
}
