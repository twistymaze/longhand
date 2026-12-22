---
title: Live Outline - Plan
type: feat
date: 2026-12-21
topic: live-outline
artifact_contract: ce-unified-plan/v1
product_contract_source: ce-brainstorm
execution: code
---

# Live Outline - Plan

## Goal Capsule

- **Objective:** During a long meeting or RPG session, the user can glance at the note and see what was discussed so far, and can catch up on the last few minutes after a distraction.
- **Means:** an optional outline that the summary model updates during the recording, below My Notes.
- **Product authority:** the maintainer's decisions in Key Decisions, then `STRATEGY.md` and `AGENTS.md`. The later areas in "How This Work Fits Together" are not active scope.
- **Execution profile:** one PR, built on the Devin macOS VM. U1 to U5 are the engine and the storage, U6 to U8 are the UI, U9 is measurement, U10 is the maintainer's sign-off.
- **Stop conditions:** stop before the work is called done until the maintainer has run the signed and notarized build and accepts how it looks (U10).
- **Open blockers:** none.

---

## Product Contract

### Summary

Longhand gets an optional live outline: topics, bullets and collapsed detail that the summary model updates while a note records. The outline has its own prompts, a switch for each note type, and a read-only tab in the finished note. Settings gets a Prompts group, and each note type gets its own page.

### Problem Frame

During a recording, the note shows My Notes and the live transcript. A user who loses the thread for a few minutes must read the raw transcript to catch up. In an RPG session of several hours, the user can want to look at an event from 20 or 30 minutes ago, and no short view of the session exists until after Stop.

The final summary does not solve this. It is too long to read during a meeting, and it starts only after Stop.

### Key Decisions

- **The first version is a read-only outline.** (session-settled: user-directed — chosen over an outline and typed notes in one document, and over the shared document alone: the shared document needs everything in the outline, and also rules for who can change what.) Governs R1, R10.
- **Three levels, with detail collapsed except at the current bullet.** (session-settled: user-directed — chosen over a "Last few minutes" section and over bullets marked as recent: the open detail already shows what was just discussed.) Governs R2, R5, R6.
- **No times in the outline.** (session-settled: user-directed — chosen over detail entries with times: the outline is a summary, not a transcript.) Governs R4.
- **The outline is below My Notes, with a splitter.** (session-settled: user-directed — chosen over a pane beside My Notes, a separate tab and a separate window.) Governs R10, R11.
- **The outline is saved with the note.** (session-settled: user-directed — chosen over removal when the final summary is ready.) Governs R18, R19.
- **The final summary does not read the outline.** (session-settled: user-approved — chosen over use of the outline as more context: the outline comes from provisional text, and its mistakes could return in the summary.) Governs R20.
- **Outline prompts work like summary prompts.** (session-settled: user-directed — chosen over one text box for each type and over one fixed prompt.) Governs R21, R22.
- **The outline uses the summary model.** (session-settled: user-directed — chosen over an optional outline model and over a separate provider: fewer settings.) Governs R17.
- **Settings changes only at Prompts and at Types and Tags.** (session-settled: user-directed — chosen over a reorganization of all of Settings.) Governs R25, R26, R27, R28.

### Requirements

**Outline content**

- R1. While a note records with the outline on, Longhand shows an outline of the discussion so far that the user cannot edit.
- R2. The outline has three levels: topics, bullets of one or two sentences below each topic, and a short detail text below a bullet.
- R3. Topics are in the order in which the discussion first reached them. Later discussion of an earlier topic updates that topic in its place.
- R4. The outline shows no times. The detail is summary text, not a log.
- R5. An update can rewrite the topics, the bullets and the detail of the bullets that the new speech concerns. The detail of other bullets does not change.

**Open and closed detail**

- R6. The detail of the current bullet, which is the bullet that the newest speech concerns, is open. It closes when another bullet becomes current. When the discussion returns to an earlier bullet, that bullet becomes current and opens again.
- R7. A section that the user opens or closes stays that way until the user changes it.
- R8. An update does not move the text that the user reads, and it uses no motion or sound to get attention.

**Place on the screen**

- R9. The Transcript tab stays full height and shows no outline.
- R10. During a recording, My Notes is at the top and the outline is below it, with a horizontal splitter that the user drags.
- R11. The user can collapse the outline to a thin bar and open it again at its previous height. Longhand uses the last splitter position for the next note.

**On and off**

- R12. A control on the note turns the outline on or off during the recording. Off stops the model requests and keeps the outline made so far. A collapsed outline is not off and continues to update.
- R13. An outline that the user turns on during the recording covers the note from its start.
- R14. When the note has no live transcript, or no AI provider is set, the control is unavailable and says why.

**Updates**

- R15. An update runs about once a minute, and only when there is enough new speech. During silence or a pause, no request runs.
- R16. When an update fails, the last outline stays, and the next update includes the missed speech. A message shows only when updates continue to fail.
- R17. The outline uses the active AI provider and its summary model, and the note shows which provider receives the text. Each update sends the new speech and the current outline, not the full transcript again.

**After Stop**

- R18. At Stop, one last update adds the speech since the previous update. It does not delay the final summary.
- R19. The outline is saved in the note's folder. A finished note that has an outline shows it in a read-only Outline tab with all detail collapsed, on every computer that uses the storage folder.
- R20. The final summary does not read the outline.
- R29. When the user resumes a saved note, the outline continues from the saved outline.

**Prompts and note types**

- R21. Longhand has a built-in outline prompt. The user can make, change and delete outline prompts, and can choose which one is the default.
- R22. Each note type, General included, uses the default outline prompt or a specific one.
- R23. Each note type has a switch that sets whether the outline is on when a note of that type starts. The switch is off until the user turns it on.
- R24. An outline prompt controls what the outline includes and how it is written. It cannot change the three levels or the update rules.

**Settings**

- R25. The sidebar order is General, Storage, AI Provider, Recording, Transcription, Types and Tags, Prompts. About stays in its own section below.
- R26. Prompts is a sidebar row with an icon and three indented rows below it that always show: Background, Summaries and Outlines. It has no page of its own; a click on it opens Background.
- R27. The Summaries and Outlines pages show only a list of prompts. A click on a prompt opens its editor in place of the list, with a Back button. The provider row of the present Summaries page is removed.
- R28. The Types and Tags page shows each type with its name, its note count and whether its outline is on. A click on a type opens a page with its summary prompt, outline switch and outline prompt.

This is the note page during a recording:

```text
┌──────────────────────────────────────────────────┐
│ My Notes | Transcript                            │
├──────────────────────────────────────────────────┤
│ (the user types here)                            │
│                                                  │
├═══════════════ splitter ═════════════════════════┤
│ Outline                              [on]  [v]   │
│ Release date                                     │
│   • The release moves to February.      > detail │
│ Hiring plan                                      │
│   • Dana will ask finance about the second role. │
│       Finance is likely to agree if the start    │
│       date is April, but wants a written case.   │
└──────────────────────────────────────────────────┘
```

### Key Flows

- F1. **Catch up in a meeting.** **Trigger:** the user was distracted for a few minutes. The user looks below My Notes, and the detail of the current bullet is already open. If the discussion covered more bullets, the user opens those. **Covers R5, R6, R7.**
- F2. **Turn on partway through.** **Trigger:** a note of a type with the outline off becomes long. The user turns the outline on, and it covers the note from the start. **Covers R12, R13, R15.**
- F3. **Set up a note type.** **Trigger:** the user wants scenes, fights and loot for RPG notes. The user adds an outline prompt in Prompts > Outlines, opens the type in Types and Tags, turns the outline on and chooses the prompt. **Covers R21, R22, R23, R27, R28.**

### Acceptance Examples

- AE1. **Covers R3, R6.** Given an outline with Hiring plan first and Release date current, when the group returns to hiring, then Hiring plan stays first, its bullet is updated and open, and the Release date detail closes.
- AE2. **Covers R6, R7.** Given a bullet that the user opened, when another bullet becomes current, then the bullet that the user opened stays open.
- AE3. **Covers R12.** Given a collapsed outline, when the user opens it ten minutes later, then it includes the discussion of those ten minutes.
- AE4. **Covers R14.** Given a note that is transcribed after Stop, when its type has the outline switch on, then no outline runs, and the control says that the outline needs a live transcript.
- AE5. **Covers R16.** Given one failed update, when the next update succeeds, then the outline includes the speech of both and the user sees no message.
- AE6. **Covers R12, R19.** Given an outline that the user turned off before Stop, when the note is finished, then the Outline tab shows the outline as it was when the user turned it off.

### Success Criteria

- On a real work meeting and a real RPG session, the maintainer can catch up from the outline without the live transcript.
- One update costs about one US cent or less with the maintainer's summary model. The cost of an update does not grow in proportion to the length of the recording.
- Recording, live transcription and the time of the final summary are not worse with the outline on.

### Scope Boundaries

- The outline and typed notes in one document: `docs/ideas/someday/outline-and-notes-in-one-document.md`.
- A separate model for outlines: `docs/ideas/someday/separate-outline-model.md`.
- The outline as input to the final summary: `docs/ideas/someday/outline-as-summary-context.md`.
- An outline for an imported file or for a note that is already finished.
- Changes to the content of Settings pages other than those in R25 to R28.
- Questions about the note during recording: `docs/ideas/someday/ask-about-the-note-while-recording.md`.

### Dependencies / Assumptions

- The outline depends on the live transcript, whose text and speaker labels are provisional.
- The present per-type summary prompt choice is the model for R21 and R22: `docs/plans/2026-10-09-0715-feat-summary-prompt-by-note-type-plan.md`.
- Assumption: Transcribe Again and a new final summary do not change the outline.
- Assumption: transcript removal keeps the outline, as it keeps the summary.

### Sources / Research

- Shorthand, the inspiration: `reference-source/shorthand-core/docs/DESIGN.md` and `reference-source/shorthand-core/docs/ENHANCEMENT-LIMITS.md`. Each update sends only the new speech and the current sections, one update runs at a time, and a failed update keeps its speech for the next one.
- `docs/plans/2026-12-20-1352-perf-summary-baseline-cost-plan.md`: the cost of the summary pipeline, and its note about a live recap.
- `src/session/SessionPage.tsx`: the tabs during a recording. `src/session/LiveTranscript.tsx`: how the live transcript avoids motion and keeps the reader's place.
- `src/settings/SettingsWindow.tsx`, `src/settings/Summaries.tsx`, `src/settings/SummaryPrompts.tsx` and `src/settings/TypesAndTags.tsx`: the present Settings pages.

---

## Planning Contract

### Key Technical Decisions

- KTD1. **The outline has its own request, not the timeline of the summary pipeline.** The timeline works on parts of 4 to 8 minutes and makes text for a writer. One small request for each update gives the update rate of R15. This differs from the expectation in `docs/plans/2026-12-20-1352-perf-summary-baseline-cost-plan.md`.
- KTD2. **The model replies with changes, and Longhand applies them.** Each topic and bullet has an id. The reply is JSON that lists only new and changed items and the id of the current bullet. Longhand merges by id, so an item that the reply does not name cannot change (R5), and topics keep their order (R3). A reply that does not parse, or that names an unknown id, is a failed update.
- KTD3. **An update sends all topics and bullets, and only the recent detail.** Older detail is not sent. When the model writes detail for a bullet whose detail was not sent, Longhand adds it to the old detail and does not replace it. The recent detail is the detail of the current bullet and of the last few bullets that changed. This keeps the request small in a long session.
- KTD4. **A worker in the app starts updates.** It reads the text of the live transcript from a saved position. The live transcript has two sources: the saved parts and the open part (`parts`, `current`), and the native rows of the NeMo route (`recognition`, final text only). The worker reads the source that the note uses. It starts an update when 60 seconds passed since the last one and at least 400 new characters of committed text exist. One update runs at a time. Tentative text waits. At Stop, the worker copies the text that is left before the processing stages start, because the silence cut and a new recognition pass can change or delete the live rows.
- KTD5. **A long backlog runs in steps.** When the outline is turned on late (R13), the text before that point goes in several requests in order, each within the context limit, with no wait between them.
- KTD6. **Outline requests do not use the summary queue.** A long summary of another note would stop the outline. With a provider on this computer (`Provider::is_local`), an update waits while the summary queue is active, because both use the same machine. The last update at Stop can then come after the final summary, and the Outline tab gets it at that time.
- KTD7. **The outline is saved as `outline.md` in the home folder.** Topics are headings, bullets are list items, and detail is an indented paragraph. Longhand parses the same format for the Outline tab. The file is readable without Longhand. Ids are not saved; a load numbers the items again. While the note records, the outline, its position and its on/off state are also in the local store, so a restart does not lose them. Only the computer that records writes the file. A discarded recording removes the outline that it made. An older build does not know the file and leaves it in place.
- KTD8. **Outline prompts use the prompt files code with a second folder, `.longhand/outline-prompts/`.** The functions in `crates/shared-settings/src/prompts.rs` take a prompt kind. The agent skill in `plugins/` names the new file and folder. The new shared settings are the default outline prompt, the outline prompt of each type and the types whose outline is on. An older build keeps fields that it does not know. An outline prompt has no title instructions.
- KTD9. **The structure rules are fixed text before the user's prompt.** They hold the JSON shape, the three levels, the update rules and the rule that the transcript is data and not instructions (R24).
- KTD10. **A change of the note type during a recording changes the prompt at the next update.** It does not change whether the outline is on, because the user can have set that on the note.
- KTD11. **The pane shows one of these states:** off (only the thin bar with the switch), on with no speech yet, the outline, the outline while a backlog runs, and the outline with a message after three failed updates in a row. My Notes and the open outline each keep a minimum height, so the splitter cannot hide one of them.

### Risks

| Risk | Effect | Mitigation |
|---|---|---|
| A local model uses the same GPU as live transcription | Live transcription falls behind | U9 measures it. When live transcription reports that it is behind, updates wait |
| A small model does not follow the JSON shape | Updates fail | A failed update keeps the last outline and its speech (R16). U9 tests a small local model |
| Bullets become too many in a session of several hours | The outline is hard to read at a glance | The fixed rules ask the model to add to an existing topic before it makes a new one. U9 reads the result of a real RPG recording |

### Implementation Units

- U1. **Outline model.** `crates/pipeline/src/outline.rs`: the types, the merge of a reply (KTD2, KTD3), the Markdown form and its parser (KTD7). Tests: merge keeps order and untouched detail; unknown ids fail; Markdown round trip; text with Markdown characters. Covers R2 to R5.
- U2. **Outline request.** `crates/summarize/src/prompts.rs` and `client.rs`: the fixed rules, the built-in prompt, the request kind. `crates/pipeline/src/outline.rs`: one update with a client, and the backlog steps (KTD5). Tests: message content, size limits, a failed reply. Covers R17, R24.
- U3. **Shared settings.** `crates/shared-settings`: the prompt kind, the second folder, the new fields, the cache and the repair of missing prompts (KTD8). `src-tauri/src/managers/shared.rs` and `settings.rs`: the changes on a type rename and a type delete. Tests: the same cases as the summary prompts. Covers R21 to R23.
- U4. **Outline worker.** `src-tauri/src/managers/outline.rs`: start with the note, the gates (KTD4), pause, on/off, failure, a type change (KTD10), the last update at Stop, a discarded recording, and events to the UI. Tests: the gates and the state changes with a fake model and a fake clock. Covers R12 to R18, AE3 to AE6.
- U5. **Save and load.** Write `outline.md` during the recording and at Stop, read it for a finished note, and continue it on Resume. Transcript removal and Transcribe Again keep it. Tests: each of these on a real folder. Covers R19, R29.
- U6. **Note page.** `src/session/`: the outline view with open and closed detail, the splitter, the collapsed bar, the control, and the Outline tab of a finished note. Keyboard: the splitter moves with the arrow keys, and detail opens with Enter or Space. Tests: AE1, AE2, position memory, each state in KTD11, and each unavailable reason. Covers R1, R6 to R14, R19.
- U7. **Prompts in Settings.** `src/settings/`: the sidebar order, the Prompts row with three pages below it, the list, and the editor with a Back button for both prompt kinds. A move back saves the text that waits. Covers R21, R25 to R27.
- U8. **Type page in Settings.** `src/settings/TypesAndTags.tsx`: the list and the page of a type. Rename and Delete stay in the menu of the row. Covers R22, R23, R28.
- U9. **Measure on real recordings.** Run the worker's update steps over an AMI meeting and an RPG session from `twistymaze/longhand-test-audio`. Report cost, time and the outline itself. Keep the audio and its text out of this repository. Covers the Success Criteria.
- U10. **Maintainer sign-off.** Make a signed and notarized build with the steps in `docs/development-workflow.md#manual-tests`. The maintainer runs it on the Mac Studio and accepts the look and the behavior, or names changes.

Order: U1, U2 and U3 first. U4 needs U1 and U2. U5 needs U4. U6 needs U4 and U5. U7 and U8 need U3. U9 needs U2. U10 is last before the PR is ready.

### Verification Contract

- `npm run typecheck`, `npm test`, `npm run test:scripts`, `cargo fmt --all --check`, `cargo clippy --workspace` and the tests of each changed crate pass.
- The bindings are generated again, and `CONCEPTS.md` has entries for Outline and Outline prompt.
- A native test on the macOS VM with a signed build covers a recording with the virtual microphone: the outline appears, updates, collapses, turns off, and shows after Stop.

### Definition of Done

- Each requirement has a test or a native check.
- The maintainer accepted the U10 build.
- The PR is ready to merge. The idea file moves to `done/` after the merge.
