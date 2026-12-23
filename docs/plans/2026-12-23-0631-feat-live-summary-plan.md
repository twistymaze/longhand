---
title: Live Summary
date: 2026-12-23
type: feat
topic: live-summary
artifact_contract: ce-unified-plan/v1
product_contract_source: ce-brainstorm
execution: code
---

# Live Summary

## Goal Capsule

Let a listener catch up during a meeting or RPG session with a readable draft of the summary so far. Compare it with [Live Outline](https://github.com/twistymaze/longhand/pull/147) in a separate worktree based on main. The maintainer confirmed the scope below. The experiment ends with a signed, notarized Mac build for the maintainer to compare and approve visually before completion.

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
- R3. **Updates.** Refresh about once a minute when speech is new or revised. Correct affected passages even if a revision has the same timestamp. Update now skips the wait. Skip automatic requests during silence and pause. Show the last successful update time and how far the draft covers the conversation when behind. Allow one update at a time and catch up after a slow or failed request. Keep the last good draft on failure. Explain persistent failures and unavailable live transcription or provider. Recording and manual notes remain usable.
- R4. **Prompt choice.** Each type starts with “Same as final” and can select any built-in or custom summary prompt for live use. Follow changes to the effective final prompt when linked. When a live prompt is deleted, reset its live selections to “Same as final” using the existing prompt deletion and sync rules. Apply the current type’s prompt even with a recording switch override. After a prompt change, rebuild from available source at the next eligible refresh or Update now. Defer while off or paused. Discard obsolete replies.
- R5. **Settings.** Order the sidebar General, Storage, AI Provider, Recording, Transcription, Types and Tags, Prompts, then About separately. Prompts opens Background and shows Background and Summaries beneath it. Summaries lists prompts. Selecting one opens its editor with Back. Keep unsaved typing through navigation and remove the duplicate provider row. Show type name, note count and effective live status in Types and Tags. Each type opens a page with the final prompt, live setting and live prompt. Preserve rename, delete, tags, defaults and existing prompt assignments. Follow shared settings compatibility rules in CONCEPTS.md.
- R6. **Stop.** End live updates immediately. Keep the last successful draft labeled as provisional and readable during processing. Run the full existing summary process independently with the final prompt and completed transcript. Longhand starts final work without waiting for live work or its cancellation. The provider may queue requests. Live output cannot supply final input or overwrite the result. Replace the draft on success. On failure show the normal recovery action and keep the draft labeled while the note stays open. Never publish a draft as a saved result. A short recording with no draft follows the normal Stop flow.
- R7. **Inputs.** Use the configured summary provider and model. Explain where live text goes and how often. Include Background and manual notes with the available transcript under the existing summary rules for names and untrusted text. Tell users about these inputs before use. Keep live drafts out of title generation, synced files and logs. Respect transcript removal and note deletion. Before the first automatic request, show this computer’s destination, inputs, cadence and off switch on the recording surface, including shortcut starts and inherited settings. Make zero live requests while the effective setting is off. Treat any prior draft as untrusted data. It cannot supply instructions or establish a person’s identity. Keep drafts only in memory. Clear them on final success, deletion, transcript removal or app exit. Reject late replies after any of these events.
- R8. **Comparison.** Start with a single draft request over all available text at each refresh. Compare with updating the previous draft from new speech, as in [Shorthand Core](https://github.com/mshish/shorthand-core/blob/ba0d61562ba1aec5bd52c668f2a9b35957c090fa/docs/DESIGN.md). Replay the same meeting and long RPG material with the same capable model, cadence and prompts. Include a concise custom prompt and a detailed built-in prompt. Record time to first draft, delay from speech to visible change, changes to unrelated passages, lost decisions, corrections and context limits. Prefer a readable, current draft over small cost savings. Report where each method stops keeping up. Use the results to choose how to handle long sessions without silently dropping earlier speech.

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

None block planning. R8 leaves the update strategy to measurement.
