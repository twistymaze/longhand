//! The usage of each step, from the turn records of a run.

mod common;

use common::{Fixed, Script, reply, text};
use rig_core::completion::Usage;
use summarize::client::RequestKind;
use summarize::prompts::Details;
use summarize::tokens;
use summary_agent::passes::{Pass, join};
use summary_agent::steps::{StepUsage, step_of, step_usage};
use summary_agent::{Limits, MemoryNoteSource, Model, ToolSet, ToolSource, TurnKind, TurnRecord};

fn turn(agent: &str, started_ms: u64, elapsed_ms: u64) -> TurnRecord {
    TurnRecord {
        agent: agent.into(),
        kind: TurnKind::Model,
        tool: None,
        argument_chars: 0,
        result_chars: 0,
        input_tokens: Some(100),
        output_tokens: Some(10),
        reasoning_tokens: None,
        cached_tokens: None,
        cache_write_tokens: None,
        estimated_tokens: None,
        cost: Some(0.5),
        host: None,
        started_ms,
        elapsed_ms,
        error: false,
        arguments: None,
        result: None,
    }
}

fn pass(model: &dyn Model, limits: Limits, lines: usize) -> Pass<'_> {
    let mut transcript = String::from("# Transcript\n\n");
    for line in 1..=lines {
        transcript.push_str(&format!("- [00:00:01] Speaker 1: Line {line}.\n"));
    }
    Pass {
        adaptive_parts: false,
        shared_layout: false,
        model,
        note: MemoryNoteSource::new(
            "note".into(),
            "2026-10-01T09:00:00-05:00".into(),
            transcript,
            String::new(),
            Details::default(),
            tokens::result_chars(limits.context_tokens as u32),
        ),
        background: String::new(),
        text: "Write a summary.".into(),
        limits,
        label: common::label(),
        at_once: 2,
        progress: None,
    }
}

#[test]
fn agents_map_to_their_steps() {
    assert_eq!(step_of("timeline 3"), "timeline");
    assert_eq!(step_of("writer"), "writer");
    assert_eq!(step_of("merge"), "writer");
    assert_eq!(step_of("writer 2"), "group writers");
    assert_eq!(step_of("auditor 12"), "auditors");
    assert_eq!(step_of("reviser"), "reviser");
    assert_eq!(step_of("title"), "title");
}

#[test]
fn turns_that_are_open_at_the_same_time_count_their_time_once() {
    let turns = [
        turn("auditor 1", 1_000, 1_000),
        turn("auditor 2", 1_000, 1_000),
        turn("auditor 3", 2_500, 500),
        turn("reviser", 3_000, 700),
    ];
    let steps = step_usage(&turns);
    assert_eq!(steps.len(), 2);
    assert_eq!((steps[0].step.as_str(), steps[0].requests), ("auditors", 3));
    assert_eq!(steps[0].elapsed_ms, 1_500);
    assert_eq!(steps[0].input_tokens, 300);
    assert_eq!(steps[0].cost, 1.5);
    assert_eq!(
        (steps[1].step.as_str(), steps[1].elapsed_ms),
        ("reviser", 700)
    );
}

#[test]
fn a_failed_request_and_a_tool_call_count_in_their_step() {
    let mut failed = turn("writer", 0, 10);
    failed.error = true;
    let mut tool = turn("writer", 10, 5);
    tool.kind = TurnKind::Tool;
    let mut no_usage = turn("writer", 15, 10);
    no_usage.input_tokens = None;
    let steps = step_usage(&[failed, tool, no_usage]);
    assert_eq!(
        steps,
        vec![StepUsage {
            step: "writer".into(),
            requests: 2,
            failed_requests: 1,
            tool_calls: 1,
            input_tokens: 0,
            output_tokens: 10,
            cost: 0.5,
            elapsed_ms: 25,
            usage_incomplete: true,
            ..StepUsage::default()
        }]
    );
}

#[tokio::test]
async fn a_reply_with_cache_counts_gives_them_to_its_turn_and_the_totals() {
    let mut cached = reply(vec![text("NONE")], 20_500, 2);
    cached.response.usage = Usage::new()
        .input_tokens(20_500)
        .output_tokens(2)
        .cached_input_tokens(20_409);
    let model = Script::new(vec![Ok(cached)]);
    let result = pass(&model, Limits::default(), 8)
        .review("The draft.", 8, 400)
        .await;
    assert_eq!(result.turns[0].cached_tokens, Some(20_409));
    assert_eq!(result.turns[0].cache_write_tokens, None);
    assert_eq!(result.totals.cached_tokens, 20_409);

    let plain = Script::new(vec![Ok(reply(vec![text("NONE")], 10, 2))]);
    let result = pass(&plain, Limits::default(), 8)
        .review("The draft.", 8, 400)
        .await;
    assert_eq!(result.turns[0].cached_tokens, None);
    assert_eq!(result.totals.cached_tokens, 0);
}

#[tokio::test]
async fn a_run_gives_one_entry_for_each_step_and_their_sums_are_the_totals() {
    // A small context: more than one timeline part and more than one
    // auditor. Each reply is the script's default text, so each auditor
    // has a finding and the reviser runs.
    let model = Script::new(Vec::new());
    let lines = 400;
    let limits = Limits {
        context_tokens: 6_000,
        ..Limits::default()
    };
    let pass = pass(&model, limits, lines);
    let chars = pass.note.transcript_chars();
    let fixed = Fixed::notes("{}");
    let tools = ToolSet::new(vec![&fixed as &dyn ToolSource]).unwrap();
    let timeline = pass.timeline(&tools, lines, chars).await;
    let review = pass.review("The summary.", lines, chars).await;
    let count = |kind| model.kinds().iter().filter(|k| **k == kind).count();
    assert!(count(RequestKind::Timeline) > 1 && count(RequestKind::Audit) > 1);
    let run = join(timeline.result, review);
    let steps = step_usage(&run.turns);
    let shape: Vec<(&str, usize)> = steps
        .iter()
        .map(|s| (s.step.as_str(), s.requests))
        .collect();
    assert_eq!(
        shape,
        vec![
            ("timeline", count(RequestKind::Timeline)),
            ("writer", count(RequestKind::Writer)),
            ("auditors", count(RequestKind::Audit)),
            ("reviser", 1),
        ]
    );
    assert_eq!(
        steps.iter().map(|s| s.input_tokens).sum::<u64>(),
        run.totals.input_tokens
    );
    assert_eq!(
        steps.iter().map(|s| s.output_tokens).sum::<u64>(),
        run.totals.output_tokens
    );
    let cost: f64 = steps.iter().map(|s| s.cost).sum();
    assert!((cost - run.totals.cost).abs() < 1e-9);
}
