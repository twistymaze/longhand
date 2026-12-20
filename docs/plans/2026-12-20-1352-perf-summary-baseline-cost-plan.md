---
title: Lower Summary Time and Cost - Plan
type: perf
date: 2026-12-20
topic: summary-baseline-cost
artifact_contract: ce-unified-plan/v1
product_contract_source: ce-brainstorm
execution: code
---

# Lower Summary Time and Cost - Plan

## Goal Capsule

- **Objective:** A summary after Stop takes less time and costs less than it does today, and its quality is the same within measurement noise.
- **Authority:** this plan, then `AGENTS.md` and `docs/plans/2026-11-25-1735-feat-summary-pipeline-in-app-plan.md` where this plan does not replace it. The areas in "How This Work Fits Together" other than the first are not active scope.
- **Open blockers:** none for planning. The maintainer approves the speed target after the baseline report (R3) and before a step is removed or made smaller.

---

## Product Contract

### Summary

Measure the time, tokens and cost of each step of the summary pipeline on a fixed test set. Then make each step cheaper, or remove it, only when judge scores stay within run-to-run noise of the pipeline as it is today. The timeline stays the base of every summary.

### Problem Frame

The pipeline runs a chain of model requests in sequence: timeline parts, a writer, auditors, a reviser and a title. The design fits a long meeting on a small-context model, and a short meeting on a large-context model pays for the same chain. The maintainer uses Haiku 5.5 and reports that a summary "feels slow": not minutes, but not quick. No measurement of time or cost for each step exists.

Two later features make this cost a blocker. A live recap would run the same engine every few minutes during a recording. Lookup tools add writer turns, and each turn sends the full history again.

### Key Decisions

- **The timeline stays the base of every summary.** (session-settled: user-directed — chosen over a path where the writer reads a short transcript directly: the timeline is what makes the summary viable, and a later live recap would use it.) Governs R5, R6.
- **Quality bar: within run-to-run noise of the pipeline as it is today.** (session-settled: user-approved — chosen over "review must always run", over "a small measured loss is acceptable" and over "only changes that cannot alter the output": the scores decide.) Governs R4, R12.
- **Measure first, then change.** (session-settled: user-approved — chosen over "same steps, cheaper calls" and over "timeline as a saved, reusable result": it goes after the measured cause with the least added scope.) Governs R1, R2, R3.
- **Two note sets.** (session-settled: user-directed — chosen over the test set alone and over real notes alone: the agent can run the test set alone, and real notes are the final check.) Governs R2, R12.
- **The review can stop running on every summary.** This replaces R3 of `docs/plans/2026-11-25-1735-feat-summary-pipeline-in-app-plan.md` when the scores permit it. (session-settled: user-approved — chosen over keeping the review mandatory.) Governs R7.

### Requirements

**Measurement**

- R1. The lab reports, for each summary run and each pipeline step, the number of requests, the input and output tokens, the cached input tokens when the provider reports them, the cost and the elapsed time.
- R2. A fixed test set of Longhand notes exists, made by Longhand's recognition from the audio in the `twistymaze/longhand-test-audio` repository: the AMI meetings and the tabletop session. The notes stay out of the Longhand repository.
- R3. A baseline report gives the R1 numbers and the judge scores for the pipeline as it is today on the test set, with the run-to-run noise of the scores. The report proposes a target for time and cost.

**Quality bar**

- R4. A change is kept only when its judge scores on the test set are within the run-to-run noise of the baseline (R3), by the difference and interval that the lab's `versus` report gives. The primary model is Haiku 5.5.
- R5. A summary of a transcript that needs more than one part at a 32,000-token context is still written with no context failure after each change.
- R6. A timeline part depends only on its transcript span, the manual notes, and the people list of the part before. No change makes a part depend on later transcript.

**Candidate changes**

Each candidate is measured alone against the baseline. Planning sets the order from the baseline report.

- R7. Review: the review runs only when it pays, or costs less when it runs. When one auditor fails, the findings of the other auditors are still used.
- R8. Writer: the writer has a small limit on tool calls. At the limit, the writer answers from what it has, and the pipeline does not run the writer again from the start.
- R9. Title: the title needs no separate request, or its request reuses cached input.
- R10. Part size: the pipeline uses fewer parts when the model's real token counts show room.
- R11. Prompt layout: requests that carry the same transcript or timeline text put it in the same position, so a hosted provider can reuse cached input.

**Final check**

- R12. Before merge, the maintainer runs the lab on the real development notes with one command that the PR gives. The change merges only when R4 also holds there.

### Acceptance Examples

- AE1. **Covers R4, R7.** Given a variant where the review does not run for notes with one timeline part, when its scores on the test set are lower than the baseline by more than the noise, then the variant is not kept and the report records the numbers.
- AE2. **Covers R8.** Given a writer that reaches its tool-call limit, when the limit is reached, then the next request asks for the summary with no tools and keeps the history, and the run has one writer attempt.
- AE3. **Covers R7.** Given three auditors where one fails, when the review continues, then the reviser gets the findings of the other two.
- AE4. **Covers R12.** Given a change that passes on the test set, when the scores on the real notes are lower than the baseline by more than the noise, then the change does not merge as it is.

### Success Criteria

- The baseline report lets the maintainer name the step that costs the most time and the step that costs the most money, without a read of the code.
- The summary reaches the time and cost target that the maintainer approves from the baseline report (R3).
- Each change that is kept, and each that is rejected, has its numbers in the PR.

### Scope Boundaries

- No path where the writer reads the transcript without a timeline.
- No timeline parts in parallel. The people list keeps the parts in sequence.
- No streamed requests and no separate model for each role.
- No saved timeline that a later summary reuses, and no live recap.
- No lookup tools and no context document.
- No change to what the user sees, other than a shorter wait and the step counts on the processing page.
- No speed tuning for local models. R5 only keeps them working.

<!-- ce-section: work-relationships -->
### How This Work Fits Together

This plan covers the lower cost baseline. The list below is the current understanding, not a committed sequence.

- Lower cost baseline (this plan).
  - Enables lookup tools for people and past notes, supplied from outside Longhand. Tool turns are affordable only with cached input and a bounded writer. Still to decide: tool access in the timeline step, where names are set.
  - Enables a live recap during a recording, with its own short prompt. Depends on R6. Still to decide: reuse of a timeline that was written from provisional live text.
- A context document for attendees and terms can proceed independently of this plan.
- Streamed requests and a model for each role can proceed independently of this plan.

### Dependencies / Assumptions

- Transcripts of the test audio go to the models under test through the maintainer's LiteLLM instance, and to the two judge models through OpenRouter, as the lab does today.
- The lab today compares agent shapes with the app's pipeline as the baseline. This plan needs the lab to run a changed pipeline against the pipeline as it is today. The AMI audio is CC BY 4.0, and the maintainer approved the tabletop recordings for tests.
- The agent's VM runs Longhand's recognition on the test audio. Verified on 2026-12-20 with `crates/pipeline/tests/end_to_end.rs`, `parakeet-unified-en-0.6b-q80` and the pyannote weights on a 23-second AMI clip. That test deletes its note, so a tool that keeps the notes in a storage folder is necessary for R2.
- LiteLLM reports cached input tokens for Haiku 5.5. Verified on 2026-12-20 with a 20,000-token prompt: a request with an Anthropic cache marker wrote the cache, and the same request read all of it. Requests with no marker cached nothing, so R11 needs explicit markers for Anthropic models. Both kinds of request took about 1 second, so cached input lowers cost and not time.
- Lab judges and the noise measure work as in `docs/plans/2026-11-20-1211-chore-summary-agent-foundation-plan.md`.

### Outstanding Questions

**Deferred to Planning**

- How the lab runs a changed pipeline against the pipeline as it is today (R3, R4).
- The tool that makes the test notes from audio and keeps them (R2).
- Which signal decides that the review "pays" for a note (R7), from the baseline data.
- How many runs for each note make the interval of R4 narrow enough to reject a real loss on a set of about 7 notes.
- Whether the lab already records elapsed time and cost for each step, or only for each run (R1).
- The size of the writer's tool-call limit (R8), from the tool use in the baseline runs.
- Whether the test set needs a transcript size between the 39-minute meetings and the 3-hour session.

### Sources / Research

- `crates/summary-agent/src/passes.rs`: timeline in sequence, writer fallback, auditors, reviser.
- `crates/summary-agent/src/lib.rs`: default limits of 100 model requests and 200 tool calls.
- `crates/summarize/src/prompts.rs`: `title_turn` keeps the writer's prefix; no other request is arranged for cached input.
- `crates/summarize/src/context.rs`: context limits come from the provider at run time for LiteLLM, OpenRouter, LM Studio, Ollama and Gemini, with a 128,000-token default.
- `crates/summary-lab/README.md`: shapes, `review` option, judges, and the warning that real note text in `.context/summary-lab/` must not be committed or shared.
- `docs/plans/2026-11-25-1735-feat-summary-pipeline-in-app-plan.md`: the review decision that this plan can replace, and the parity result with noise of about 0.1 to 0.3.
- `reference-source/shorthand-core/docs/ENHANCEMENT-LIMITS.md` and `docs/DESIGN.md`: Shorthand's live notes send only new transcript and the current note sections on each pass, and never read the full transcript again.
