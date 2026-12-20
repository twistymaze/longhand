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
- **Means:** measure each step in the lab, then test each candidate change behind a lab-only option and keep only the changes that pass (KTD2, KTD5).
- **Authority:** this plan, then `AGENTS.md` and `docs/plans/2026-11-25-1735-feat-summary-pipeline-in-app-plan.md` where this plan does not replace it. The areas in "How This Work Fits Together" other than the first are not active scope.
- **Execution profile:** one PR. U1 to U4 build the measurement, U5 is the baseline report, and U6 to U10 are the candidate changes and the decision.
- **Stop conditions:** stop after U5 until the maintainer approves a target. Stop when the baseline report shows that the candidates cannot reach a useful target. Stop before the PR for the maintainer's check on real notes (R12).
- **Who finishes:** the agent takes the PR to merge-ready. The maintainer runs the R12 check and merges.
- **Open blockers:** none for U1 to U5. U6 to U10 wait for the target approval.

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

**Gates on the work**

- The maintainer approves the time and cost target after the baseline report (U5). U6 to U10 start after that approval.
- The maintainer runs the lab on the real development notes before merge (R12, U10).

**Deferred to implementation**

- The signal for "the review pays for this note" (R7). The baseline report (U5) gives, for each note, the number of findings, the number of edits that the reviser applied, and the score with and without the review. If no signal separates the notes, R7 is decided between the three variants of KTD7 for all notes.
- The writer's tool-call limit (R8). The start value is 8. The baseline report gives the tool calls of each writer run, and U7 sets the limit above the largest count of a run that ended with a summary.
- A transcript size between the 39-minute meetings and the 3-hour session. The test set does not add one. If the baseline shows that the 3-hour note decides a result alone, cut the first 90 minutes of the tabletop audio as one more note.

### Sources / Research

- `crates/summary-agent/src/passes.rs`: timeline in sequence, writer fallback, auditors, reviser.
- `crates/summary-agent/src/lib.rs`: default limits of 100 model requests and 200 tool calls.
- `crates/summarize/src/prompts.rs`: `title_turn` keeps the writer's prefix; no other request is arranged for cached input.
- `crates/summarize/src/context.rs`: context limits come from the provider at run time for LiteLLM, OpenRouter, LM Studio, Ollama and Gemini, with a 128,000-token default.
- `crates/summary-lab/README.md`: shapes, `review` option, judges, and the warning that real note text in `.context/summary-lab/` must not be committed or shared.
- `docs/plans/2026-11-25-1735-feat-summary-pipeline-in-app-plan.md`: the review decision that this plan can replace, and the parity result with noise of about 0.1 to 0.3.
- `reference-source/shorthand-core/docs/ENHANCEMENT-LIMITS.md` and `docs/DESIGN.md`: Shorthand's live notes send only new transcript and the current note sections on each pass, and never read the full transcript again.
- `crates/summary-lab/src/run.rs`: `baseline` calls `pipeline::summarize::produce` and saves only the summary and the elapsed time of the full run in `BaselineFile`.
- `crates/summary-lab/src/versus.rs`: compares the agent summaries of each run with the baselines of the first run. It has no comparison of baselines with baselines.
- `crates/summary-agent/src/lib.rs`: `TurnRecord` and `RunTotals` hold tokens, cost and time for each turn, with no cached-token field and no step name.
- `crates/summary-agent/src/passes.rs`: `review` sizes each auditor range to fill the context, so a 128,000-token model reads a usual meeting with one auditor.
- Rig 0.47.2: the usage of a reply has `cached_input_tokens` and `cache_creation_input_tokens`, and request options have a `cache` field with provider mappings.

---

## Planning Contract

**Product Contract preservation:** the Product Contract is unchanged except Outstanding Questions, where the planning questions are answered below or moved to implementation.

### Key Technical Decisions

- KTD1. **The usage of each step comes from the turn records.** Each turn already has a request kind (timeline part, writer, auditor, reviser, title). The agent adds the cached-read and cache-write tokens to each turn record, and groups the records by step into a step report. `produce` returns that report with the summary. The app does not save or show it. A turn that a checkpoint replays has no usage, so the lab measures only runs with no saved turns (R1).
- KTD2. **One options value changes the pipeline, and its default is today's behavior.** `pipeline::summarize` gets a `PipelineOptions` value: review mode, writer tool limit, cache markers, shared prefix layout and part sizing. The app passes the default. The lab sets it from a `pipeline` object in the run configuration, and the options are part of the baseline reuse key. (session-settled: user-approved — chosen over a second copy of the pipeline in the lab and over branches compared by hand: one switch for each candidate lets the lab measure each alone, and R4 decides the default.) Governs R4, R7 to R11.
- KTD3. **A kept change becomes the default, and a rejected change leaves the code.** After U10, an option stays only when the app or the lab still needs both values. (session-settled: user-approved — chosen over keeping each option as a setting: the options are for measurement, not for users.)
- KTD4. **`versus` compares the pipeline summaries of two runs.** A new `--baselines` flag pairs baseline sample k of each run with baseline sample k of the reference run, for each note and model. The judge code, the paired difference and the 90% interval stay as they are.
- KTD5. **Noise comes from the pipeline compared with itself.** The baseline run has 4 samples for each note. `versus --baselines` on samples 1 and 2 against samples 3 and 4 of the same options gives the noise: the half-width of its 90% interval for each judge score. A candidate also has 4 samples. It passes when its mean difference to the baseline is not below the negative of the noise on any judge score, and it has no context failure. (session-settled: user-approved — 4 samples chosen over more: each added sample adds judge requests through OpenRouter.) Governs R3, R4.
- KTD6. **The test notes are made once by a lab command and then fixed.** `summary-lab notes` imports each audio file through `pipeline::import` with the catalog recognition models into a storage folder outside the repository. A recognition change after that does not change the notes. If the single-stream diarization change merges before U5, the notes are made again once, on the new recognition. The set is 8 notes: 6 AMI meetings, the 3-hour tabletop session and the 11-minute recording (R2).
- KTD7. **The review has three modes: full, none and merged.** Full is today's review. None returns the draft. Merged applies when one auditor range covers the transcript: the auditor returns the edits itself, and no reviser request follows. With more than one range, merged falls back to full. Partial findings (AE3) apply in each mode and are not a candidate (R7).
- KTD8. **At the tool-call limit, the writer gets one more request with no tools and the same history.** `NoToolSupport`, `MalformedCalls`, `ContextExceeded` and `CutOff` keep the second attempt from the start, because their history is not usable (R8, AE2).
- KTD9. **The title stays a separate request.** It runs after the summary is saved, so it adds no wait, and one request for both would change the checkpoint format. `title_turn` already repeats the writer's prefix; U8 adds the cache marker to it. (session-settled: user-approved — chosen over a title in the writer's reply.) Governs R9.
- KTD10. **Cache markers go only to Anthropic models**, through the direct provider, LiteLLM or OpenRouter. The marker is on the last block of the stable prefix: the writer's first message for writer turns and the title, and the transcript block when the shared layout is on. Other providers get no marker. (session-settled: user-approved — chosen over markers for each provider: only the Anthropic route is verified to need one and to report it.) Governs R11.
- KTD11. **R11 has two parts that are measured apart.** Markers on writer turns and the title cannot change the output, so only cost and time are measured. The shared layout does change the prompts: the timeline part and the auditor of the same lines use one system prompt and put the transcript block first, with the step's instructions after it. It can change the output, so R4 decides it. The shared layout gives cached input only when an auditor range equals a timeline part's range.
- KTD12. **Part size uses the real token count of the first part.** The first part keeps today's estimate. Its reply gives the real input tokens, from which the pipeline computes the bytes for each token of this transcript and sizes the later parts. The count comes only from earlier parts, so R6 holds. A note with one part does not change (R10).
- KTD13. **The 32,000-token check uses Haiku 5.5 with `context_tokens` set to 32,000** on the tabletop note and the longest AMI note (R5). A real local model is not part of the agent's runs.

### High-Level Technical Design

Requests for one note today, and the candidate that changes each one:

| Step | Requests today | Candidate |
|---|---|---|
| Timeline parts | 1 for each part, in sequence | Fewer parts (KTD12); shared layout (KTD11) |
| Writer | 1 or more turns, plus a second attempt from the start on some outcomes | Tool limit with one closing request (KTD8); cache marker (KTD10) |
| Group and merge writers | Only when the timeline does not fit | No change |
| Auditors | 1 for each range, at most 4 at one time | Review mode (KTD7); shared layout (KTD11) |
| Reviser | 1, only when a finding exists | Review mode merged (KTD7) |
| Title | 1, after the summary is saved | Cache marker (KTD9) |

```mermaid
flowchart TB
  A[U1-U4: usage record, options, lab commands] --> B[U5: baseline report and noise]
  B --> C{Maintainer approves a target}
  C -->|no useful target| X[Stop and report]
  C -->|approved| D[U6-U9: candidates behind options]
  D --> E[U10: versus for each candidate]
  E -->|passes KTD5| F[Becomes the default]
  E -->|fails| G[Removed from the code]
  F --> H[Maintainer check on real notes]
  G --> H
  H -->|passes| I[PR ready to merge]
  H -->|fails| D
```

### Assumptions

- Rig's `cache` request option puts an Anthropic cache marker in a Chat Completions request to LiteLLM. Not verified. U8 checks it first with a request-body test. If Rig does not send it, U8 adds the marker through the request's extra parameters, as the manual test on 2026-12-20 did.
- `pipeline::import` can run with no app, from a command-line tool, as `crates/pipeline/tests/end_to_end.rs` does.
- Recognition of the 8 test files takes a few hours at most on the agent's VM. The 23-second test ran at about 2 times real time for transcription.

### Risks

| Risk | Effect | Mitigation |
|---|---|---|
| 8 notes give a wide noise interval | A real quality loss passes R4 | The R12 check on real notes; U5 reports the interval so the maintainer sees it before approval |
| Most of the time is output tokens, not steps | The candidates give little | The stop condition after U5 |
| The shared layout lowers timeline quality | The candidate fails R4 | It is a separate option (KTD11) and is removed if it fails |
| The staged AMI meetings and the noisy tabletop audio are not like work meetings | A change passes on the test set and fails on real notes | R12; a failed R12 sends the change back to U10 |
| The single-stream diarization change merges during this work | Test notes do not match the app's recognition | KTD6: notes are fixed; made again once only before U5 |
| A cache write costs more than plain input, and a short prefix is below the provider's minimum size for a cache | Markers raise the cost of a summary with one writer turn, or do nothing | U10 keeps the markers only when the measured cost of the test set goes down |
| Options left in the code after the decision | Dead branches in the pipeline | KTD3 and the Definition of Done |

---

## Implementation Units

### U1. Cached tokens and step names in the usage record

- **Goal:** each turn record has cached-read and cache-write tokens, and a run gives its totals for each step.
- **Requirements:** R1.
- **Dependencies:** none.
- **Files:** `crates/summarize/src/client.rs`, `crates/summary-agent/src/lib.rs`, `crates/summary-agent/src/passes.rs`, `crates/summarize/tests/client.rs`, `crates/summary-agent/tests/passes.rs`.
- **Approach:**
  1. Read Rig's `cached_input_tokens` and `cache_creation_input_tokens` from the reply usage into `AgentReply`.
  2. Add both to `TurnRecord` and `RunTotals`, summed by `add` and `add_after` like the input tokens.
  3. Keep the request kind on each turn record. Add a step report to the results of `Pass::timeline` and `Pass::review`: one entry for each step with requests, tokens, cached tokens, cost and elapsed time (KTD1).
  4. Elapsed time of a step with requests at the same time (auditors) is the time from the first request to the last reply, not the sum.
- **Patterns to follow:** `RunTotals::add` and `add_after` in `crates/summary-agent/src/lib.rs`; the fake model in `crates/summary-agent/tests/common`.
- **Test scenarios:**
  - A reply whose usage has 20,409 cached-read tokens gives a turn record with that count, and a reply with no cache fields gives none.
  - A run with 2 timeline parts, 1 writer turn, 2 auditors and 1 reviser gives a step report with 4 entries whose request counts are 2, 1, 2 and 1.
  - The token and cost sums of the step entries equal the run totals.
  - Two auditors that run at the same time, each 1 second long, give a review step time near 1 second and not 2 (the fake model controls the times; no real delay).
  - A turn with an error is counted in the requests of its step.
- **Verification:** the step report of a fake run matches its turn records, and the existing tests of the two crates pass unchanged.

### U2. Pipeline options and the step report from `produce`

- **Goal:** the app pipeline takes the options of KTD2 and returns the step report.
- **Requirements:** R1, R4.
- **Dependencies:** U1.
- **Files:** `crates/pipeline/src/summarize.rs`, `crates/pipeline/src/runner.rs`, `crates/summary-agent/src/passes.rs`, `crates/pipeline/tests/summary_turns.rs`.
- **Approach:**
  1. Add `PipelineOptions` with the default equal to today's behavior. `Pass` carries the part that the passes use.
  2. `produce` takes the options and returns the step report with the summary. The runner passes the default and drops the report.
  3. `send_title_request` returns the usage of the title request, so the lab can add it as the title step.
  4. The options do not change the checkpoint keys of a default run, so a summary that stopped before the update still continues.
- **Patterns to follow:** `SummaryEndpoint` as the value that the lab and the runner both build.
- **Test scenarios:**
  - `produce` with default options on the scripted model of `summary_turns.rs` sends the same requests in the same order as before this unit.
  - The returned step report has the timeline, writer and review steps with the request counts of the script.
  - A run that continues from saved turns returns a report that marks the saved turns as not measured.
  - A summary checkpoint written before this unit is still read and continued (`crates/pipeline/tests/summary_upgrade.rs` passes unchanged).
- **Verification:** the app's behavior with default options is unchanged, shown by the existing runner and summary tests.

### U3. Lab: pipeline options, step table and `versus --baselines`

- **Goal:** the lab runs the app pipeline with options, reports each step, and compares the pipeline summaries of two runs.
- **Requirements:** R1, R3, R4.
- **Dependencies:** U2.
- **Files:** `crates/summary-lab/src/run_config.rs`, `crates/summary-lab/src/run.rs`, `crates/summary-lab/src/report.rs`, `crates/summary-lab/src/versus.rs`, `crates/summary-lab/src/main.rs`, `crates/summary-lab/README.md`, `crates/summary-lab/tests/config.rs`, `crates/summary-lab/tests/run.rs`.
- **Approach:**
  1. `RunConfig` gets an optional `pipeline` object with the fields of `PipelineOptions`, and `shape: "none"` so a run can have baselines only.
  2. `baseline` passes the options to `produce`, sends the title request, and saves the step report in `BaselineFile`. Old baseline files with no report still load.
  3. The options are part of `baseline_key`, so a run with other options never reuses a baseline.
  4. `report` adds one table: for each step, the mean requests, input, output and cached tokens, cost and seconds, and the share of the run's time and cost. It also lists, for each note, the writer's tool calls, the findings and the applied edits.
  5. `versus --baselines` works as KTD4 says. With one run and `--split`, it compares samples 1 and 2 with samples 3 and 4 of that run and prints the noise of KTD5.
- **Patterns to follow:** the cache and resume logic of `baseline`; the pairing and interval code of `versus`; the tables of `report.rs`.
- **Test scenarios:**
  - A configuration with `pipeline: {"review": "none"}` parses, and an unknown field or mode is refused with the field's name.
  - Two configurations that differ only in `pipeline` give different baseline keys, and two equal ones give the same key.
  - A baseline file from before this unit loads with no step report, and the report prints "not measured" for it.
  - A run folder with a saved step report gives a step table whose shares add to 100%.
  - `versus --baselines` on two runs with 4 samples each pairs sample k with sample k for each note, and refuses runs whose notes or models differ.
  - `versus --baselines --split` on one run with 4 samples gives one difference and interval, and refuses a run with fewer than 4 samples.
  - `--dry-run` prints the baseline requests of a `shape: "none"` run and writes nothing.
- **Verification:** a dry run and a report from saved files work with no network. The real proof is U5.

### U4. Lab: test notes from audio

- **Goal:** one command makes Longhand notes from audio files and keeps them in a storage folder that the lab reads.
- **Requirements:** R2.
- **Dependencies:** none.
- **Files:** `crates/summary-lab/src/notes.rs` (new), `crates/summary-lab/src/main.rs`, `crates/summary-lab/src/lib.rs`, `crates/summary-lab/Cargo.toml`, `crates/summary-lab/README.md`, `crates/summary-lab/tests/notes.rs` (new).
- **Approach:**
  1. `summary-lab notes --audio <file>... --storage <folder> --models <folder>` imports each file through `pipeline::import` with summarizing off (KTD6).
  2. The command refuses a storage folder inside the repository, and skips a file whose note already exists in the storage folder.
  3. It prints, for each file, the audio length, the transcript lines, the speakers and the share of voiced audio that has text.
  4. The README gives the model files, their catalog names and the rule that the storage folder stays out of the repository.
- **Execution note:** this is mostly wiring of existing pipeline code. Prove it with a run on one short AMI clip before the tests are complete.
- **Patterns to follow:** the setup of `crates/pipeline/tests/end_to_end.rs`; `snapshot.rs` for reading a storage folder.
- **Test scenarios:**
  - A storage folder inside the repository is refused before any file is read.
  - A missing model file gives an error that names the file, with no partial note left.
  - A file whose note is already in the storage folder is skipped and reported as present.
  - Ignored test with real models (as `end_to_end.rs`): a 23-second AMI clip gives one note with a transcript that `summary-lab run --dry-run` then lists.
- **Verification:** the 8 notes of KTD6 exist in the storage folder, and a lab dry run lists all 8.

### U5. Baseline report and target

- **Goal:** the maintainer has the numbers for today's pipeline and approves a target.
- **Requirements:** R3, R5.
- **Dependencies:** U3, U4.
- **Files:** none in the repository. Run folders stay in `.context/summary-lab/`.
- **Approach:**
  1. Run today's pipeline (default options) on the 8 notes with `litellm:claude-haiku-5-5`, 4 samples each, and judge them.
  2. Run `versus --baselines --split` for the noise (KTD5).
  3. Run the two notes of KTD13 at `context_tokens` 32,000 and confirm that each needs more than one part and ends with a summary.
  4. Give the maintainer a report in chat: the step table, the noise for each judge score, the most expensive step by time and by cost, the share of time that is output tokens, and a proposed target with the candidates that can reach it.
  5. Stop for the approval (Goal Capsule).
- **Test expectation:** none -- this unit runs the lab and writes no code.
- **Verification:** the report meets the first Success Criterion, and the maintainer answers with a target or a stop.

### U6. Review: partial findings and modes

- **Goal:** a failed auditor no longer discards the other findings, and the review mode is an option.
- **Requirements:** R7, AE1, AE3.
- **Dependencies:** U2, U5.
- **Files:** `crates/summary-agent/src/passes.rs`, `crates/summarize/src/prompts.rs`, `crates/summary-agent/tests/passes.rs`, `crates/summarize/tests/prompts.rs`.
- **Approach:**
  1. When an auditor fails, record its range in the result detail and continue. The reviser gets the findings of the other auditors. When each auditor fails, keep the draft as today.
  2. Add the modes of KTD7. Merged mode needs one prompt that asks the auditor for the reviser's edit format, and uses the existing edit code.
  3. A cancel still stops the review at once.
- **Patterns to follow:** `review`, `kept` and the edit code in `passes.rs`; the `audit` and reviser prompts.
- **Test scenarios:**
  - Covers AE3. Three auditors where the second fails: the reviser's request has the findings of the first and third, and the result detail names the range that was not audited.
  - Each auditor fails: the draft is returned, with no reviser request.
  - One auditor fails and the others answer "none": the draft is returned and the detail names the failed range.
  - Mode none: no auditor or reviser request is sent, and the result is the draft.
  - Mode merged with one range: one request, its edits are applied, and no reviser request follows.
  - Mode merged with one range and the reply "none": the draft is returned.
  - Mode merged with two ranges: the requests equal those of mode full.
  - Mode merged with an edit whose `find` text occurs twice: the edit is dropped and the other edits apply, as in mode full.
  - A cancel during the auditors returns the cancel and sends no reviser request.
- **Verification:** mode full with no failed auditor sends the same requests as before this unit.

### U7. Writer: tool-call limit with one closing request

- **Goal:** a writer that reaches its tool limit answers from its history.
- **Requirements:** R8, AE2.
- **Dependencies:** U2, U5.
- **Files:** `crates/summary-agent/src/passes.rs`, `crates/summary-agent/src/lib.rs`, `crates/summarize/src/prompts.rs`, `crates/summary-agent/tests/passes.rs`, `crates/summary-agent/tests/loop.rs`.
- **Approach:**
  1. The writer's tool-call limit is an option (default today's 200). The limit for the app is set in U10 from the baseline data.
  2. At the limit, the loop sends one more request with no tool definitions, the full history and a short instruction to write the summary now (KTD8).
  3. If that request fails, the existing second attempt from the start runs.
- **Patterns to follow:** `Pass::writer` and the loop's handling of `ToolCallLimit`.
- **Test scenarios:**
  - Covers AE2. Limit 2 and a model that asks for a third tool call: the next request has no tool definitions, has the 2 tool results in its history, and the run has one writer attempt.
  - The closing request's reply is the summary of the run, and the outcome is a summary.
  - A model that makes 1 tool call and then answers, with limit 2: no closing request is sent.
  - The closing request fails with a cut-off: the second attempt from the start runs once.
  - `MalformedCalls` with limit 2 not reached: the second attempt from the start runs, as today.
  - A run that stops and continues after the closing request reads the saved reply and sends nothing.
- **Verification:** with the default limit, the requests of the existing writer tests are unchanged.

### U8. Cache markers and the shared layout

- **Goal:** Anthropic models read cached input on writer turns and the title, and optionally on the auditor.
- **Requirements:** R9, R11.
- **Dependencies:** U1, U2, U5.
- **Files:** `crates/summarize/src/client.rs`, `crates/summarize/src/prompts.rs`, `crates/summary-agent/src/passes.rs`, `crates/summarize/tests/request_bodies.rs`, `crates/summarize/tests/golden/request-bodies/`, `crates/summarize/tests/prompts.rs`.
- **Approach:**
  1. Decide from the model id and provider whether the request gets a marker (KTD10).
  2. Markers option: mark the stable prefix of writer turns and of the title request.
  3. Shared layout option: one system prompt for the timeline part and the auditor, the transcript block first, the marker on it, then the people list, the manual notes, the draft (auditor only) and the step's instructions (KTD11).
  4. The shared layout keeps the rules for untrusted transcript text and the escaped blocks.
- **Execution note:** start with a request-body test that fails until the marker is in the body sent to a LiteLLM route (see Assumptions).
- **Patterns to follow:** the golden request bodies; `title_turn`; `block` and `Tag` in `prompts.rs`.
- **Test scenarios:**
  - A writer request for `claude-haiku-5-5` through LiteLLM has one cache marker on the last block of the first user message, and the same request for `gpt-6.1-terra` has none.
  - The same holds for the direct Anthropic provider and for an `anthropic/` model on OpenRouter.
  - With markers off, each golden request body is byte-equal to today's.
  - The title request's prefix is byte-equal to the writer's final request, including the marker.
  - Shared layout on: the timeline part and the auditor of the same lines have byte-equal text from the start of the request to the end of the transcript block.
  - Shared layout on: a transcript line that contains a closing block tag is still escaped.
  - Shared layout off: the timeline and audit prompts are byte-equal to today's.
- **Verification:** a lab run of one note with markers on shows cached-read tokens above zero on the title, and on the second writer turn when the writer calls a tool, in the step table.

### U9. Part size from real token counts

- **Goal:** later timeline parts use the room that the first part's real count shows.
- **Requirements:** R5, R6, R10.
- **Dependencies:** U1, U2, U5.
- **Files:** `crates/summary-agent/src/passes.rs`, `crates/summary-agent/tests/passes.rs`.
- **Approach:**
  1. Behind the part-size option, compute the bytes for each token from the first part's reported input tokens and its request bytes (KTD12).
  2. Size the later parts with that ratio, less a 5% margin, and never above the room that the output limit permits.
  3. When the first reply has no usage, keep the estimate.
  4. A context failure on a resized part halves that part and continues.
- **Patterns to follow:** `part_lines`, `next_first` and the overlap of adjacent parts.
- **Test scenarios:**
  - A first part of 30,000 bytes that reports 6,000 input tokens (5 bytes for each token) makes the later parts larger than the 3.5 estimate gives, and the run has fewer parts.
  - A first part that reports more tokens than the estimate makes the later parts smaller.
  - A first reply with no usage gives the same parts as today.
  - A transcript of one part sends the same single request as today.
  - Each part's request has only its lines, the manual notes and the earlier people list (R6): no line number above the part's last line appears in it.
  - A resized part that gets a context failure is sent again at half size, and the run ends with a timeline.
  - Adjacent resized parts keep the same line overlap as today.
- **Verification:** the two notes of KTD13 at 32,000 tokens end with a summary and no context failure, with the option on.

### U10. Decide each candidate, set the defaults, final check

- **Goal:** each candidate is measured alone, the passing ones are the app's defaults, and the maintainer has the command for real notes.
- **Requirements:** R4, R5, R12, AE1, AE4.
- **Dependencies:** U6, U7, U8, U9.
- **Files:** `crates/pipeline/src/summarize.rs`, `crates/summary-agent/src/passes.rs`, `crates/summarize/src/prompts.rs`, `crates/summary-lab/README.md`, `crates/summary-lab/configs/` (new: the test-set and real-notes configurations, with no note text), `docs/plans/2026-11-25-1735-feat-summary-pipeline-in-app-plan.md` (a note that its R3 is replaced, only if the review mode changes).
- **Approach:**
  1. For each candidate option alone: 4 samples on the 8 notes, `versus --baselines` against the U5 run, and the rule of KTD5. Order: the candidates with the largest measured share of time first.
  2. Run the passing candidates together and apply KTD5 to the combination, and the 32,000-token check of KTD13.
  3. Make the passing combination the default of `PipelineOptions`. Remove the options and code of the rejected candidates (KTD3).
  4. Update the tests whose expected requests change with the new defaults.
  5. Give the maintainer one lab command and configuration for the real development notes. It runs today's pipeline and the new defaults, 4 samples each, and prints the KTD5 result. Stop for the result before the PR.
  6. Put the numbers of each kept and each rejected candidate in the PR description, with no note text.
- **Execution note:** follow `docs/solutions/workflow-issues/evaluation-tool-runs-before-a-pr.md`: the lab results go to the maintainer before the PR.
- **Test scenarios:**
  - `PipelineOptions::default()` equals the accepted combination, and a test names each field's value.
  - No option of a rejected candidate is left: the configuration parser refuses its field.
  - The scripted pipeline run in `crates/pipeline/tests/summary_turns.rs` sends the requests of the new defaults.
  - Covers AE1. The lab's pass rule returns "not kept" for a difference below the negative noise, and "kept" for a difference inside it (unit test on the rule with fixed numbers).
- **Verification:** the combination meets the approved target on the test set and R4 on the real notes (AE4), or the PR records which part did not and was removed.

---

## Verification Contract

| Gate | Applies to | Signal |
|---|---|---|
| `cargo test -p summarize`, `-p summary-agent`, `-p pipeline`, `-p summary-lab` | Each unit, for its crates | New tests fail before the change and pass after it |
| `cargo fmt --all --check`, workspace tests and `clippy` | Once before the push | Clean |
| `scripts/check-windows.sh`, `node scripts/check-timing.ts` | Before the push | Clean; no test waits on real time |
| `scripts/check-licences.sh` | U4, if a dependency is added | Stored licence list matches |
| `node scripts/check-rules.ts` | After the last commit, alone | Clean |
| Lab baseline run (U5) | Before U6 | Step table, noise and target approved |
| `summary-lab versus --baselines` for each candidate (U10) | Each candidate and the combination | Passes KTD5 |
| 32,000-token run (KTD13) | After each kept change | Summary written, no context failure |
| Lab on real development notes (R12) | Before the PR | Passes KTD5 on the maintainer's computer |

The exit criterion is the time and cost target that the maintainer approves after U5, at a quality that passes KTD5 on both note sets.

---

## Definition of Done

- U1 to U10 are complete, and each unit's verification holds.
- The PR description has the baseline step table, the noise, and the numbers of each kept and each rejected candidate. It has no note text.
- The app's default pipeline is the accepted combination. No option or code of a rejected candidate is left, and no experiment code from an approach that was dropped is in the diff.
- `.context/summary-lab/` and the test-note storage folder are not in the repository.
- `crates/summary-lab/README.md` describes `notes`, the `pipeline` object, the step table and `versus --baselines`.
- The PR is one PR with a `perf` title, and the maintainer's R12 result is recorded in it.
