---
title: Live Summary
date: 2026-12-23
deepened: 2026-12-23
type: feat
topic: live-summary
artifact_contract: ce-unified-plan/v1
product_contract_source: ce-brainstorm
execution: code
---

# Live Summary

## Goal Capsule

Let a listener catch up during a meeting or RPG session with a readable draft of the summary so far. Compare it with [Live Outline](https://github.com/twistymaze/longhand/pull/147) in a separate worktree based on main. The maintainer confirmed the scope below. The experiment ends with a signed, notarized Mac build for the maintainer to compare and approve visually before completion.

**Decision within U1.** Share measured results and examples with the maintainer. Wait for a decision before choosing the production method, cadence or configurability and before starting U2. Approval starts this plan at U1. U1 stays open until the maintainer reviews the measurements and the decision is recorded. Continue with U2 on the same worktree after that decision.

## Product Contract

### Summary

An optional Live Summary sheet shows a draft during recording. The user can choose how much detail to see through the existing summary prompts. After Stop, Longhand writes a fresh summary from the completed transcript.

### Problem Frame

Someone who missed ten minutes may need the decision, its reason and the current question together. A chronological list can spread that information over several topics. Can a draft regroup related points quickly enough to read during the conversation, even when a decision changes?

### Key Decisions

- The maintainer chose a provisional draft. This permits a faster, less thorough pass while recording. The completed summary retains its own quality checks (R6).
- Keep the recording controls familiar so the comparison tests the usefulness of the text (R1–R3). Use one prompt library so a user can try a shorter live version without duplicating the final prompt (R4–R5).

### Requirements

- R1. **Recording.** Show a read-only Live Summary sheet below My Notes. Use the existing summary formatting. Let the user resize and collapse it, restore its height and read earlier text without losing their place or typing focus on refresh. Collapsing it lets updates continue. Make controls keyboard accessible. Keep the screen reader’s place and expose update status without rereading the draft.
- R2. **Enablement.** The Recording default starts off for new and existing users. Each type, including General, can inherit, always enable or always disable it. Apply the type at recording start and when it changes. A switch on the sheet overrides enablement for this recording. Off stops live requests and leaves the last draft readable. Enabling partway through includes the available transcript from the beginning, including earlier recordings on Resume.
- R3. **Updates.** Refresh at an interval chosen after measurement when speech is new or revised. Correct affected passages even if a revision has the same timestamp. Update now skips the wait. Suspend requests during pause. During silence, skip automatic calls unless speech, corrections or retries remain pending. Show the last successful update time and how far the draft covers the conversation when behind. Allow one update at a time and catch up after a slow or failed request. Keep the last good draft on failure. Explain persistent failures and unavailable live transcription or provider. Recording and manual notes remain usable.
- R4. **Prompt choice.** Each type starts with “Same as final” and can select any built-in or custom summary prompt for live use. Follow changes to the effective final prompt when linked. When a live prompt is deleted, reset its live selections to “Same as final” using the existing prompt deletion and sync rules. Apply the current type’s prompt even with a recording switch override. After a prompt change, rebuild from available source at the next eligible refresh or Update now. Defer while off or paused. Discard obsolete replies.
- R5. **Settings.** Order the sidebar General, Storage, AI Provider, Recording, Transcription, Types and Tags, Prompts, then About separately. Prompts opens Background and shows Background and Summaries beneath it. Summaries lists prompts. Selecting one opens its editor with Back. Keep unsaved typing through navigation and remove the duplicate provider row. Show type name, note count and effective live status in Types and Tags. Each type opens a page with the final prompt, live setting and live prompt. Preserve rename, delete, tags, defaults and existing prompt assignments. Follow shared settings compatibility rules in CONCEPTS.md.
- R6. **Stop.** End live updates immediately. Keep the last successful draft labeled as provisional and readable during processing. Run the full existing summary process independently with the final prompt and completed transcript. Longhand starts final work without waiting for live work or its cancellation. The provider may queue requests. Live output cannot supply final input or overwrite the result. Replace the draft on success. On failure show the normal recovery action and keep the draft labeled while the note stays open. Never publish a draft as a saved result. A short recording with no draft follows the normal Stop flow.
- R7. **Inputs.** Use the configured summary provider and model. Explain where live text goes and how often. Include Background and manual notes with the available transcript under the existing summary rules for names and untrusted text. Tell users about these inputs before use. Keep live drafts out of title generation, synced files and logs. Respect transcript removal and note deletion. Before the first automatic request, show this computer’s destination, inputs, cadence and off switch on the recording surface, including shortcut starts and inherited settings. Make zero live requests while the effective setting is off. Treat previous drafts as untrusted data. They cannot supply instructions or establish a person’s identity. Keep drafts only in memory. Clear them on final success, deletion, transcript removal or app exit. Reject late replies after any of these events.
- R8. **Comparison.** Start with a single draft request over all available text at each refresh. Compare with updating the previous draft with a rolling 15 minutes of earlier transcript as context and new speech labeled separately, as in [Shorthand Core](https://github.com/mshish/shorthand-core/blob/ba0d61562ba1aec5bd52c668f2a9b35957c090fa/docs/DESIGN.md). Replay the same meeting and long RPG material with the same capable model, cadence and prompts. Include a concise custom prompt and a detailed built-in prompt. Record time to first draft, delay from speech to visible change, changes to unrelated passages, lost decisions, corrections and context limits. Prefer a readable, current draft over small cost savings. Report where each method stops keeping up. Use the results to choose how to handle long sessions without silently dropping earlier speech.

### Key Flows

- F1. **Catch up (R1–R3, R7).** Start with the default off. Enable after ten minutes. The first draft covers the opening discussion. Type in My Notes while a refresh finishes. The cursor stays in place. After a failed refresh the next success includes the missed discussion.
- F2. **Change type (R2, R4–R5).** Start by shortcut. Switch to a type with a concise live prompt and a detailed final prompt. An old reply arriving late cannot restore the previous format. Deleting the concise prompt restores the link to the final one.
- F3. **Finish (R6–R8).** Change a decision just before Stop with an update in flight. The draft can still show the old decision while processing. The final summary uses the corrected decision and the detailed prompt. Verify the same final inputs with live updates disabled.

### Acceptance Examples

- AE1. **Overrides (R2, R4).** With Recording off, an always-on type starts updates. Turn them off on the sheet, then switch to another always-on type. No live request starts. Turn them back on and the next request uses the new type’s prompt.
- AE2. **Navigation (R4–R5).** Edit a prompt and immediately go Back. Reopen it and verify the last words. Select it for live use only. The final assignment stays intact.
- AE3. **Late reply (R3, R6).** Hold a live request open at Stop. Verify Longhand sends the final request while the live reply is held. Let final processing finish, then release the live reply. The note still shows the completed summary. Repeat with a failed final request and verify the recovery action and draft label.
- AE4. **Long recording (R8).** Record a decision early, correct it much later and return to it near the end. Check when the draft reflects the correction, whether the reason survived and whether unrelated passages moved. Replay a correction to earlier transcript text and a run that exceeds the model’s context limit. At matched points in Live Summary and Live Outline, compare how quickly and accurately a reader can identify the decision, its reason and the open question.

### Scope Boundaries

This experiment excludes outline generation, a second saved summary, live editing of generated text, a separate model selector and a new prompt category. Selection between the two experiments belongs to the maintainer.

### Open Questions

The method, interval and need for a user setting depend on the U1 decision. One minute is a trial interval.

## Planning Contract

### Key Technical Decisions

- KTD1. **Measure before choosing.** Use a local replay driver with the existing Rust summary client, endpoint, model settings, context resolution and prompt rules. Both methods return the entire replacement summary in Markdown on every call. Longhand replaces the visible draft in one step after validating the response. It never requests edit operations or merges passages. Incremental refers only to transcript coverage. Skip title instructions, tools, audit and revision in live calls. Keep the existing final pipeline independent. Covers R4, R6–R8.
- KTD2. **Use source time for the rolling window.** Live Outline approximates 15 minutes with 12,000 bytes in [its pipeline](https://github.com/twistymaze/longhand/pull/147). For the incremental trial, use timestamps so speech rate does not determine coverage. At each successful boundary T, send the prior draft, earlier speech from T minus 15 minutes through T, then all new speech after T through the request snapshot. Start at zero when less history exists. Distinguish rows at equal times by source identity. Label earlier text as context already covered. Give the model this instruction with the complete existing draft. “Preserve the wording and order of earlier passages unless new evidence materially changes their meaning. Correct a superseded decision, an error or a changed commitment where it appears. Add new information in the relevant place. Do not paraphrase for style or repeat events from the overlap.” The first pass uses available speech from the start. At three hours, a full refresh sends all three hours. A rolling refresh sends the complete prior draft, the 15 minutes before its coverage boundary and all new speech. Both return the complete three-hour summary. Covers R2–R4, R8.
- KTD3. **Compute the request budget before sending.** Reuse the configured limit, catalog or probe and fallback from crates/summarize. Account for instructions, Background, notes, draft, formatting and output reserve. Report the first snapshot that exceeds each method’s budget. Defer any alternative for oversized input until the maintainer reviews the results. Never drop pending speech or quietly shorten the requested context. When even a minimum request cannot fit, retain the last good draft and report the limit. Covers R3, R7–R8.
- KTD4. **One app-owned worker.** The Rust manager owns the current recording’s draft, a request generation and the last accepted source snapshot. Use the capture lifecycle even when the main window is closed. Listen for changes and read the current snapshot on demand. Hold no store or capture lock across model calls. A separate cancellable task keeps live work out of the final summary queue. Yield to final work on a shared local model. Stop invalidates the generation synchronously and signals cancellation without joining the task. A server may finish an abandoned request. Covers R2–R3, R6.
- KTD5. **Keep settings additive.** In crates/shared-settings, follow the existing shared field and type map patterns. Use an off default, sparse type overrides and optional live prompt IDs. Absence means inherit or Same as final. Reuse prompt IDs, the existing editor and final prompt resolver. Preserve unknown fields on write, cached values in read-only mode, and repair deleted references using existing sync rules. Carry overrides through type rename, remove them on delete and include live uses in prompt deletion counts. A recording override is temporary. Resume starts a new recording choice. Covers R2, R4–R5.

### High-Level Technical Design

**Input.** Start from LiveManager::transcript in src-tauri/src/managers/live.rs. Use saved parts and only the committed text of the open part on the part route, or committed recognition rows on the native route. Avoid counting both. On Resume include prior saved transcript text or local retained segments once. Use the latest saved manual notes and current Background at dispatch. Preserve data delimiters and the existing name rules. Reuse the provider resolution in managers/processing.rs, including Keychain failures, network disclosure, model options and routing. Keep speech, notes, prompts and model replies out of diagnostics.

**Refresh.** Compare source identity and content, including previously seen rows. Capture a stable boundary for each request. Later appended text waits for the next call. Ignore tentative churn. Mark the visible draft as awaiting revision, including for screen readers, until a correction succeeds. A revision to covered text invalidates stale output and triggers a rebuild from source at the next opportunity. A changed type, prompt, Background or provider invalidates the old request and any derived context that no longer applies. Manual notes edited during a request go into the next refresh. Advance coverage only after a complete, nonempty reply. Coalesce ticks and Update now into one pending refresh. Pause or interruption suspends calls. Off cancels and freezes the sheet. Resume or re-enable catches up. Retry failed pending speech with bounded backoff, including after speech ends. Distinguish a persistent failure from a single missed refresh.

**Surface.** Expose a typed snapshot command and change event keyed by note and generation. Subscribe before loading and reject older snapshots. In src/session/SessionPage.tsx mount the sheet below NotesTab while recording. Share summary rendering and the visual conventions of the outline sheet. Keep the editor mounted and anchor reading position across replacements. Show waiting, current, behind, disabled and persistent-error states with keyboard and screen-reader support. On shortcut and normal starts, let the recording surface signal when it has displayed the provider, inputs, cadence and Off control for this recording and destination. Start the first automatic interval after display. If the window stays hidden, defer that first request until display. No user confirmation is required. Test delayed and hidden windows with inherited enablement. Collapse affects visibility only.

**Handoff.** At Stop show the frozen draft in Summary alongside ProcessingStatus, including any required user actions. Preserve existing behavior when no draft exists. Distinguish a published final result from a saved failure stub or a previous summary on Resume. Keep recovery controls available. Dispose of failed drafts when the note closes. Clear per-note state on deletion, transcript removal, final success and shutdown. Scope pending drafts by recording so a new recording cannot receive an older reply.

### Implementation Units

**U1. Run the experiment and decide how to implement Live Summary.** Work in the separate live-summary worktree. Use a temporary local driver near crates/summary-lab. Keep private inputs and generated output outside the public repository. Use gpt-6-luna on the configured LiteLLM endpoint. Verify access and approved material first. If unavailable, report the missing resource and obtain it before treating a substitute as evidence.

1. Replay one meeting and one multi-hour RPG session at matched source times. Test a concise custom prompt and Play-by-play summary. Include initial speech, changed decisions, corrections at existing timestamps, late references to early material, silence and a backlog. Use the same notes, model options and source boundaries for both methods.
2. Compare full refresh and rolling update per KTD1–KTD3. Start with 60 and 120 seconds. Try 180 seconds if calls overlap the shorter intervals. Use matched checkpoints for quality and a continuous stretch at each interval for latency. Give each method and interval its own simulated clock. Carry accepted drafts and boundaries from the start through missed ticks and failures. Advance arrivals using actual request duration with one active request. Never seed a late rolling sample with a fresh full summary. Distinguish simulated delay from observed duration. Include late-session output growth, a forced small context limit and a failed request. Pair a new unrelated topic with a later reversal of an earlier decision. Check that the first leaves earlier text nearly intact and the second changes the affected passage. Include instruction-like speech across multiple refreshes. Check a late name reference after its only evidence leaves the overlap. Verify that the model avoids unsupported attribution.
3. Report sample counts, median and slowest request, time to first useful text, age of newest covered speech, skipped ticks, input and output sizes and failures by method, interval and prompt. Check decisions, reasons, unresolved questions and unrelated paragraph changes against the source. Show consecutive drafts at the same width and reading position. Report how often earlier passages visibly change, how much text moves and whether the reader loses their place. Occasional small wording changes are acceptable. Repeated distracting rewrites count against a method. Use exact text matches only as a diagnostic. Show an example diff. Show short comparable examples privately. Compare catch-up with the outline at matched points when available. Identify any missing comparison explicitly. Cost is secondary.
4. **Stop and wait for the maintainer.** Share the table, examples, limitations and a recommendation. Ask which method and timing to take forward and whether timing should be configurable. Record the measurements, decision and rationale in this plan to complete U1. Update the affected units and verification criteria before continuing to U2. If neither method is viable, agree on a revised experiment. Do not silently pick a winner or start production work.

**U2. Selected request path.** Implement only the approved strategy in crates/summarize and crates/pipeline. Reuse the tested message construction and budgeting. Test context boundaries, untrusted text, incomplete output, failure recovery and the accepted long-session behavior. Verify the agreed level of wording stability against U1. Check that a complete response replaces the draft atomically and a truncated response leaves it intact. Covers R3–R4, R7–R8.

**U3. Settings and bindings.** Implement KTD5 and expose choices through the settings managers, commands and generated bindings. Test old and mixed-version files, unavailable shared storage, prompt repair and type changes. Covers R2, R4–R5.

**U4. Worker and handoff.** Wire KTD4 into capture, processing and note lifecycle events. Add snapshot and notification bindings. Use a controlled clock and held responses for race tests. Verify coverage advances under continuous tentative changes with slow replies. Covers R2–R4, R6–R7.

**U5. Settings and recording UI.** Implement R5 in SettingsWindow, Recording, TypesAndTags and the existing prompt editor. Follow the sidebar order and Back behavior in R5. Connect the recording sheet and post-Stop Summary view. Test navigation, accessibility, scroll, disclosure and failure states. Covers R1–R7.

**U6. Verification and sign-off.** Complete the checks below. Provide a signed, notarized Mac ZIP and launch and cleanup steps. Wait for the maintainer’s visual sign-off. Deliver one comparison PR from the isolated branch. Leave the choice between experiments to the maintainer.

### Risks and Verification Contract

- A full rewrite can fall behind or move unrelated paragraphs. U1 measures both on the same source. Watch successive refreshes in the running app at the approved cadence. Verify a reader can keep reading earlier text without repeated distracting changes or scroll jumps.
- A stale response can expose text on the wrong note. Exercise AE1–AE4, two simultaneous note lifecycles, Off during a call, deletion, Resume and late success after Stop. Hold a fake provider response open and verify final dispatch and exact final inputs independently of the draft.
- Exercise both transcript routes, revisions, missing provider, failure stub, retry and paused capture. Verify no live calls when effectively off. Confirm no draft reaches saved note files, titles or logs.
- Follow docs/development-workflow.md for local checks, including Rust formatting, tests, Clippy, generated bindings, frontend tests, type checks and script checks. Review the same revision with simplification and code review. Recheck fixes.
- Record a signed macOS app test with virtual input, shortcut start, type changes, manual refresh, splitter, typing, Stop and Resume. Use public material for shared evidence. Compare the sheet and settings with #147 on the Mac Studio. Verify recording responsiveness with live updates enabled.

### Definition of Done

The maintainer has chosen the method and cadence after seeing U1 results, accepted the Mac build, and received measured tradeoffs, native test evidence and a merge-ready PR. The final summary uses the full existing process.
