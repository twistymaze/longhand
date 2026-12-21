//! The usage of each step of a run, from its turn records.
//!
//! A step is a group of agents that do the same work: the timeline parts,
//! the writers, the auditors, the reviser. The time of a step is the time
//! in which at least one of its turns was open, so auditors that run at
//! the same time do not count twice.

use serde::{Deserialize, Serialize};

use crate::{TurnKind, TurnRecord};

/// The usage of one step of a run.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct StepUsage {
    /// "timeline", "group writers", "writer", "auditors", "reviser",
    /// "title", or the agent's name for an agent of another shape.
    pub step: String,
    /// The model requests, also those that failed.
    pub requests: usize,
    pub failed_requests: usize,
    pub tool_calls: usize,
    pub input_tokens: u64,
    pub output_tokens: u64,
    pub cached_tokens: u64,
    pub cache_write_tokens: u64,
    pub cost: f64,
    pub elapsed_ms: u64,
    /// True when a reply reported no usage, so the token totals miss it.
    pub usage_incomplete: bool,
}

/// The step of the agent `agent` of the timeline flow and the review.
pub fn step_of(agent: &str) -> &str {
    let name = agent
        .trim_end_matches(|c: char| c.is_ascii_digit())
        .trim_end();
    match name {
        "timeline" => "timeline",
        "writer" if name.len() < agent.len() => "group writers",
        "writer" | "merge" => "writer",
        "auditor" => "auditors",
        other => other,
    }
}

/// The usage of each step of `turns`, in the order in which the steps
/// start.
pub fn step_usage(turns: &[TurnRecord]) -> Vec<StepUsage> {
    let mut steps: Vec<(StepUsage, Vec<(u64, u64)>)> = Vec::new();
    for turn in turns {
        let name = step_of(&turn.agent);
        let at = match steps.iter().position(|(step, _)| step.step == name) {
            Some(at) => at,
            None => {
                let step = StepUsage {
                    step: name.to_string(),
                    ..StepUsage::default()
                };
                steps.push((step, Vec::new()));
                steps.len() - 1
            }
        };
        let (step, open) = &mut steps[at];
        open.push((turn.started_ms, turn.started_ms + turn.elapsed_ms));
        if turn.kind == TurnKind::Tool {
            step.tool_calls += 1;
            continue;
        }
        step.requests += 1;
        if turn.error {
            step.failed_requests += 1;
            continue;
        }
        step.input_tokens += turn.input_tokens.unwrap_or(0);
        step.output_tokens += turn.output_tokens.unwrap_or(0);
        step.cached_tokens += turn.cached_tokens.unwrap_or(0);
        step.cache_write_tokens += turn.cache_write_tokens.unwrap_or(0);
        step.cost += turn.cost.unwrap_or(0.0);
        step.usage_incomplete |= turn.input_tokens.is_none() || turn.output_tokens.is_none();
    }
    steps
        .into_iter()
        .map(|(mut step, open)| {
            step.elapsed_ms = covered(open);
            step
        })
        .collect()
}

/// The total length of the union of the intervals `open`.
fn covered(mut open: Vec<(u64, u64)>) -> u64 {
    open.sort_unstable();
    let mut total = 0;
    let mut end = 0;
    for (from, to) in open {
        let from = from.max(end);
        if to > from {
            total += to - from;
            end = to;
        }
    }
    total
}
