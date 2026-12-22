---
title: Live Outline - Plan
type: feat
date: 2026-12-21
deepened: 2026-12-21
topic: live-outline
artifact_contract: ce-unified-plan/v1
product_contract_source: ce-brainstorm
execution: code
---

# Live Outline - Plan

## Goal Capsule

- **Objective:** During a long meeting or RPG session, the user can glance at the note and see what was discussed so far, and can catch up on the last few minutes after a distraction.
- **Means:** an optional outline that the summary model updates during the recording, below My Notes.
- **Product authority:** the maintainer's decisions in Key Decisions, then `STRATEGY.md` and `AGENTS.md`. The items in Scope Boundaries are not active scope.
- **Execution profile:** one PR, built on the Devin macOS VM. U1 to U5 are the engine and the storage, U6 to U8 are the UI, U9 is measurement and comes before the rest of the work, U10 is the maintainer's sign-off.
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
- **The outline follows its end, as the transcript does.** (session-settled: user-directed — chosen over a "Show current" button: the end of the outline is then generally in view.) Governs R8.
- **The switch of a note type also applies when the user picks the type during the recording.** (session-settled: user-approved — chosen over the switch at the start only: a note that the shortcut starts has the default type.) Governs R23.
- **Each update sends only changes, not the whole outline.** (session-settled: user-approved — chosen over a new outline in each reply: on real recordings, the reply of a new outline grew to 2,500 to 6,000 tokens and 15 to 24 seconds per update within 40 minutes, and one model dropped earlier bullets.) Governs R3, R5.
- **The model combines no bullets in an update, and every update sees the whole outline with its detail.** (session-settled: user-approved — chosen over a combine operation and over hidden older detail: no model used the combine operation, and the whole outline costs about 0.1 cent per update.) Governs R5.
- **Each update also sends the speech of the last 15 minutes as context.** (session-settled: user-directed — chosen over only the new speech and over 3 minutes: "Why not a rolling 15 minutes?") Governs R17.
- **A tidy-up each 15 minutes of recording gives the whole outline better topics.** (session-settled: user-approved — chosen over updates alone: one update cannot see how large a subject becomes.) Governs R3, R8.
- **A bullet is a short phrase, and the explanation goes in its detail.** (session-settled: user-directed — chosen over bullets of one or two sentences: on the samples of real recordings, "Each bullet is almost a paragraph … it's not outline-ish if these are the main bullets".) Governs R2.
- **The outline may need a capable model.** (session-settled: user-directed — chosen over tuning for small local models: core functions work with local models, and optional functions such as the outline can need a more capable model.) The switch of each type is off by default, and Settings says that small local models may not work well. Governs R23.
- **No times in the outline.** (session-settled: user-directed — chosen over detail entries with times: the outline is a summary, not a transcript.) Governs R4.
- **The outline is below My Notes, with a splitter.** (session-settled: user-directed — chosen over a pane beside My Notes, a separate tab and a separate window.) Governs R10, R11.
- **The pane is a sheet named "Live Outline".** (session-settled: user-directed — chosen over a bar with a caret, a tab with sharp corners, a flowing tab and a floating pill, after mockups of each.) The name opens and closes it, a grab bar changes its height, and a small switch turns it on or off. The Outline tab of a finished note keeps the name "Outline". Governs R10, R11.
- **The user can ask for an update now.** (session-settled: user-directed — chosen over updates only each minute.) The bottom line of the sheet has "Update now" and the time of the last update. Governs R15.
- **One default for all note types, on the Recording page.** (session-settled: user-directed — chosen over a switch that each type must turn on: "I don't want to have to turn it on one by one for every note type".) A type uses the default, or is always on or always off. The default is off. Governs R23, R28.
- **The outline covers personal conversation.** (session-settled: user-directed — chosen over a rule that leaves out small talk: that rule dropped half of a real getting-to-know-you meeting.) Governs R21.
- **The outline is saved with the note.** (session-settled: user-directed — chosen over removal when the final summary is ready.) Governs R18, R19.
- **The final summary does not read the outline.** (session-settled: user-approved — chosen over use of the outline as more context: the outline comes from provisional text, and its mistakes could return in the summary.) Governs R20.
- **Outline prompts work like summary prompts.** (session-settled: user-directed — chosen over one text box for each type and over one fixed prompt.) Governs R21, R22.
- **The outline uses the summary model.** (session-settled: user-directed — chosen over an optional outline model and over a separate provider: fewer settings.) Governs R17.
- **Settings changes only at Prompts and at Types and Tags, and with one switch at Recording.** (session-settled: user-directed — chosen over a reorganization of all of Settings.) Governs R25, R26, R27, R28.

### Requirements

**Outline content**

- R1. While a note records with the outline on, Longhand shows an outline of the discussion so far that the user cannot edit.
- R2. The outline has three levels: topics, bullets below each topic, each a short phrase of about 4 to 12 words, and a detail text of a few sentences below a bullet.
- R3. Topics are in the order in which the discussion first reached them. Later discussion of an earlier topic updates that topic in its place.
- R4. The outline shows no times. The detail is summary text, not a log.
- R5. An update can rewrite the topics, the bullets and the detail of the bullets that the new speech concerns. It can also combine bullets of one topic that say the same thing. The detail of other bullets does not change.

**Open and closed detail**

- R6. The detail of the current bullet, which is the bullet that the newest speech concerns, is open. It closes when another bullet becomes current. When the discussion returns to an earlier bullet, that bullet becomes current and opens again.
- R7. When the user opens or closes the detail of a bullet, it stays that way until the user changes it. This has priority over R6, also when that bullet becomes current again.
- R8. The outline scrolls in its own area and follows its end while the user is at the end. When the user scrolled up, an update does not move the text that the user reads, and a "Scroll to bottom" button shows. An update to an earlier topic does not scroll to it. An update uses no motion or sound to get attention.

**Place on the screen**

- R9. The Transcript tab stays full height and shows no outline.
- R10. During a recording, My Notes is at the top and the outline is below it, with a horizontal splitter that the user drags.
- R11. The user can close the sheet to a thin strip and open it again at its previous height. Longhand uses the last splitter position for the next note.

**On and off**

- R12. A control on the note turns the outline on or off during the recording. Off stops the model requests, and the outline made so far stays readable. A collapsed outline is not off and continues to update.
- R13. An outline that the user turns on during the recording covers the note from its start. In a resumed note, this includes the earlier recordings.
- R14. When the note has no live transcript, or no AI provider is set, the control is unavailable and says why.

**Updates**

- R15. An update runs about once a minute, and only when there is enough new speech. During silence or a pause, no request runs. "Update now" runs an update with no wait.
- R16. When an update fails, the last outline stays, and the next update includes the missed speech. A message shows only when updates continue to fail.
- R17. The outline uses the active AI provider and its summary model, and the note shows which provider receives the text. Each update sends the new speech, all topics and bullets, and only the recent detail, not the full transcript again.

**After Stop**

- R18. At Stop, one last update adds the speech since the previous update. It does not delay the final summary, and it continues after a restart of the app.
- R19. The outline is saved in the note's folder. A note that has an outline shows it in a read-only Outline tab with all detail collapsed from Stop on, also while the note is processed or waits for the user. A finished note shows it on every computer that uses the storage folder.
- R20. The final summary does not read the outline.
- R29. When the user resumes a saved note, the outline continues from the saved outline. Speech that the outline does not have, because it was off or failed, goes in first if the outline is on. The outline is on or off as it was at the last Stop, and a choice that the user made on the note stays, on each computer.

**Prompts and note types**

- R21. Longhand has a built-in outline prompt. The user can make, change and delete outline prompts, and can choose which one is the default.
- R22. Each note type, General included, uses the default outline prompt or a specific one.
- R23. A default on the Recording page sets whether the outline is on for a new note. Each note type uses the default, or is always on or always off. It applies when the note starts and when the user changes the type during the recording. It does not apply after the user used the control on that note. The default is off until the user turns it on.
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
│ v Outline   Text goes to OpenRouter      [on]    │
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
- AE2. **Covers R6, R7.** Given a bullet that the user opened, when another bullet becomes current, then the bullet that the user opened stays open. Given a bullet that the user closed, when it becomes current again, then it stays closed.
- AE3. **Covers R12.** Given a collapsed outline, when the user opens it ten minutes later, then it includes the discussion of those ten minutes.
- AE4. **Covers R14.** Given a note that is transcribed after Stop, when its type has the outline switch on, then no outline runs, and the control says that the outline needs a live transcript.
- AE5. **Covers R16.** Given one failed update, when the next update succeeds, then the outline includes the speech of both and the user sees no message.
- AE6. **Covers R12, R19.** Given an outline that the user turned off before Stop, when the note is finished, then the Outline tab shows the outline as it was when the user turned it off.
- AE7. **Covers R8, R3.** Given a user at the end of the outline, when a new topic is added, then the outline shows it. Given a user who scrolled up, when a topic is added, then the text stays in its place and "Scroll to bottom" shows.
- AE8. **Covers R23.** Given a note that the shortcut started with the default type, when the user picks a type whose switch is on, then the outline turns on. Given that the user turned the outline off on the note first, then it stays off.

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
- Considered and not built: a removal of the outline of a discarded recording. Such a recording is under one second, or its folder is already gone.
- Considered and not built: a wait when a local model slows live transcription. `LiveStatus::Behind` does not report this lag. Build a measure of the lag only if the Mac Studio check in U10 shows that live transcription is worse with the outline on.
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
- KTD2. **The model replies with changes, and Longhand applies them.** Each topic and bullet has an id. The reply is JSON that lists only new and changed items and the id of the current bullet. Longhand merges by id, so an item that the reply does not name cannot change (R5), and topics keep their order (R3). The merge accepts small mistakes of shape when their meaning is clear: an id that the model made up for a new item, a bullet in the place of a topic, a bullet under another topic, and a new topic or bullet with the text of one that exists. It ignores a change that it cannot place. A reply that does not parse gets one new try at once; a second failure is a failed update.
- KTD3. **An update sends the whole outline, the speech of the last 15 minutes as context, the recording time and the new speech.** The context is in its own block, marked as speech that the outline already has. The recording time comes with the usual number of topics for that length (one for each 8 to 25 minutes). The parts that change least come first, so that a provider can cache the start of the request.
- KTD4. **A worker in the app starts updates.** It reads the text of the live transcript from a saved position. The live transcript has two sources: the saved parts and the open part (`parts`, `current`), and the native rows of the NeMo route (`recognition`, final text only). The worker reads the source that the note uses. It starts an update when 60 seconds passed since the last one and at least 400 new characters of committed text exist. One update runs at a time. Tentative text waits. After Stop, the worker waits until the live worker saved its last part, then copies the text that is left to the local store. The processing of the note stays suspended until this copy is stored, because the silence cut and a new recognition pass can change or delete the live rows. The model request does not hold the processing.
- KTD5. **A long backlog runs in steps.** When the outline has earlier speech to add (R13, R29), it goes in several requests in order, each within the context limit, with no wait between them. The source is chosen for each earlier recording: a recording that is not saved yet uses its rows in the local store, and a saved recording uses `transcript.md`, because a save deletes its rows. When the outline and one step do not fit the context limit, the update fails (R16).
- KTD6. **Outline requests do not use the summary queue.** A long summary of another note would stop the outline. With a provider on this computer (`Provider::is_local`, or Custom with a loopback address), an update waits while the summary queue is active, because both use the same machine. A summary that starts during an update does not wait; the overlap is one short request. The last update at Stop can then come after the final summary, and the Outline tab gets it at that time.
- KTD7. **The outline is saved as `outline.md` in the home folder.** Topics are headings, bullets are list items, and detail is an indented paragraph. The front matter holds the note time up to which the outline covers the speech, the on/off state, whether the user used the control, and whether the end of the recording is missing. A Resume on any computer uses these (R29). Longhand parses the same format for the Outline tab. The parser keeps each line that it does not know as text, so a Resume does not remove text that a person added. Ids are not saved; a load numbers the items again.
  - **While the note records,** the outline, its position, its on/off state and the speech that waits are only in the local store. Longhand writes the file after Stop, and again when the last update finishes later. This prevents a change in a synced folder each minute.
  - **After Stop,** launch continues a copy at Stop or a last update that did not finish, and processing of the note waits for the copy. The last update stops after three failed attempts with increasing waits between them. A provider that cannot be reached does not count as an attempt. After the third failure, the Outline tab shows one line that says that the end of the recording is not in the outline.
  - **The write.** When the storage folder is not available, the write tries again, also after a restart. The outline state in the store is deleted only after a successful write, so that no note text stays there. The cleanup of database backups (`crates/session-core/src/backup.rs`) also deletes it for saved notes. Before a write, Longhand compares the file with the fingerprint that this computer last read or wrote, as `sync_notes` in `crates/pipeline/src/early_home.rs` does. A file that another computer changed stays, and the waiting state is deleted.
  - Only the computer that records writes the file. An older build does not know the file and leaves it in place.
- KTD8. **Outline prompts use the prompt files code with a second folder, `.longhand/outline-prompts/`.** The functions in `crates/shared-settings/src/prompts.rs` take a prompt kind. The agent skill in `plugins/` names the new file and folder. The new shared settings are the default outline prompt, the outline prompt of each type and the types whose outline is on. An older build keeps fields that it does not know. An outline prompt has no title instructions.
- KTD9. **The structure rules are fixed text before the user's prompt.** They hold the JSON shape, the three levels, the update rules and the rule that the transcript is data and not instructions (R24).
- KTD10. **A change of the note type during a recording changes the prompt at the next update and applies the switch of the new type.** The store keeps whether the user used the control on the note. After that, a type change does not change the switch (R23).
- KTD11. **The pane shows one of the states in this table.** My Notes and the open outline each keep a minimum height, so the splitter cannot hide one of them. The user can collapse each state that has content. The bar names the provider whenever the control is available, with the name and the "unencrypted" text of `src/session/ProcessingStatus.tsx` (R17).
- KTD12. **Each 15 minutes of recording, and one time after the last update, a tidy-up sends the whole outline without the transcript, and gets the whole outline back.** It can combine and split topics and move small points into the detail of a bigger bullet, but it keeps the facts. A bullet with the same text keeps its id, and each other item gets a new one. The pane shows a tidied outline only when the reader is at the end of the outline or the pane is collapsed; a reader who scrolled up sees it after "Scroll to bottom".

| State | The bar | Below the bar |
|---|---|---|
| Unavailable | The reason (R14); the switch is disabled | The outline, if one exists |
| Off, no outline | The provider; the switch is off | Nothing |
| Off, with an outline | The provider; the switch is off | The outline, with no updates |
| On, no speech yet | The provider | A line that says when the outline starts |
| On | The provider | The outline |
| On, with a backlog | The provider | A line that says that Longhand reads the earlier speech, or the outline so far |
| On, three failed updates in a row | The provider and the error | The last outline |

### High-Level Technical Design

```mermaid
flowchart TB
  L[Live transcript] -->|committed text after the position| W[Outline worker]
  T[transcript.md of a resumed note] -->|earlier speech| W
  W -->|state and waiting speech| S[(Local store)]
  W -->|speech, topics, bullets, recent detail| M[Summary model]
  M -->|changes by id| G[Merge]
  G --> S
  G -->|event| P[Outline pane]
  S -->|after Stop| F[outline.md]
  F --> O[Outline tab, all computers]
```

This is the life of the outline after Stop:

```mermaid
stateDiagram-v2
  [*] --> Recording
  Recording --> Copying: Stop, live worker saved its last part
  Copying --> LastUpdate: speech stored, processing can start
  Copying --> Writing: no speech left or outline off
  LastUpdate --> LastUpdate: failed, or app restarted
  LastUpdate --> Writing: updated, or three failures
  Writing --> Writing: storage folder not available
  Writing --> [*]: file written, store state deleted
  LastUpdate --> Recording: Resume
```

### Risks

| Risk | Effect | Mitigation |
|---|---|---|
| A local model uses the same GPU as live transcription | Live transcription falls behind | U10 compares it on the Mac Studio with the outline on and off, because the VM cannot test GPU speed |
| A model does not follow the JSON shape | Updates fail | The merge accepts small mistakes of shape, and a reply that does not parse gets one new try. On real recordings with `gpt-6-luna` and Haiku 5.5, no update failed after this change. Small local models are not a target (Key Decisions) |
| Bullets become too many in a session of several hours | The outline is hard to read at a glance, and each update costs more | Each update gets the size of the outline for the recording time, and the tidy-up each 15 minutes corrects the scale of the topics (KTD3, KTD12). U9 reads the result of a real RPG recording |

### Implementation Units

- U1. **Outline model.** `crates/pipeline/src/outline.rs`: the types, the merge of a reply (KTD2, KTD3), the Markdown form and its parser (KTD7). Tests: merge keeps order and untouched detail; a reply with small mistakes of shape; a tidy-up that replaces the outline; a file with text that a person added; Markdown round trip; text with Markdown characters. Covers R2 to R5.
- U2. **Outline request.** `crates/summarize/src/prompts.rs` and `client.rs`: the fixed rules, the built-in prompt, the request kind. `crates/pipeline/src/outline.rs`: one update with a client, and the backlog steps (KTD5). Tests: message content, size limits, a failed reply. Covers R17, R24.
- U3. **Shared settings.** `crates/shared-settings`: the prompt kind, the second folder, the new fields, the cache and the repair of missing prompts (KTD8). `src-tauri/src/managers/shared.rs` and `settings.rs`: the changes on a type rename and a type delete. Tests: the same cases as the summary prompts. Covers R21 to R23.
- U4. **Outline worker.** `src-tauri/src/managers/outline.rs`: start with the note, the gates (KTD4), pause, on/off, failure, a type change (KTD10), the copy and the last update at Stop, the continuation at launch, the end of the stored state (KTD7), the wait for a local provider (KTD6), and events to the UI. Tests, with a fake model and a fake clock: the gates and the state changes; a part that is saved after Stop; a quit before the last update; a last update that fails three times; a provider that cannot be reached after Stop; a backup that holds waiting speech of a saved note; Custom on `localhost` and on another host; a type change before and after the user used the control. Covers R12 to R18, R23, AE3 to AE6, AE8.
- U5. **Save and load.** Write `outline.md` after Stop, read it for a finished note, and continue it on Resume. Transcript removal and Transcribe Again keep it. The library scan, the conflict copies, and the agent skill in `plugins/` know the file. Tests on a real folder: each of these; Resume with no outline; Resume with an outline that was off before Stop, which stays off; Resume before the first save; a storage folder that is not available at Stop; a late last update after a change from another computer. Covers R13, R19, R29.
- U6. **Note page.** `src/session/`: the outline view with open and closed detail, the splitter, the collapsed bar, the control with the provider name, the scroll area with "Scroll to bottom" in the style of `src/session/LiveTranscript.tsx`, and the Outline tab from Stop on. Keyboard: the splitter moves with the arrow keys, and detail opens with Enter or Space. Tests: AE1, AE2, AE7, position memory, each state in KTD11, each unavailable reason, the provider name for a cloud, a local and a Custom provider, the Outline tab while the note is processed, and the line for a missing end. Covers R1, R6 to R14, R17, R19.
- U7. **Prompts in Settings.** `src/settings/`: the sidebar order, the Prompts row with three pages below it, the list, and the editor with a Back button for both prompt kinds. A move back saves the text that waits. Covers R21, R25 to R27.
- U8. **Type page in Settings.** `src/settings/TypesAndTags.tsx`: the list and the page of a type. Rename and Delete stay in the menu of the row. Covers R22, R23, R28.
- U9. **Measure on real recordings.** Run the worker's update steps over an AMI meeting and an RPG session from `twistymaze/longhand-test-audio`. Test the maintainer's summary model and a small local model. Report cost, time, the number of topics and bullets over time, and the outline itself. When one update costs more than the Success Criterion, or the outline of the RPG session repeats itself or is too long to read at a glance, change KTD2, KTD3 or the fixed rules and measure again before the other units continue. Keep the audio and its text out of this repository. Covers the Success Criteria.
- U10. **Maintainer sign-off.** Make a signed and notarized build with the steps in `docs/development-workflow.md#manual-tests`. The maintainer runs it on the Mac Studio and accepts the look and the behavior, or names changes. With a local summary model, the maintainer also records with the outline on and off, and compares whether live transcription falls behind and when the final summary is ready.

Order: U1 and U2, then U9, then the rest. U3 has no dependency. U4 needs U1 and U2. U5 needs U4. U6 needs U4 and U5. U7 and U8 need U3. U10 is last before the PR is ready.

A first version of U1 to U8 exists on the local branch `devin/1797903324-live-outline` of the Devin VM that made the plan, from before this revision. The branch is not on GitHub. Compare it with each unit; do not assume that it is complete.

### Verification Contract

- `npm run typecheck`, `npm test`, `npm run test:scripts`, `cargo fmt --all --check`, `cargo clippy --workspace` and the tests of each changed crate pass.
- The bindings are generated again, and `CONCEPTS.md` has entries for Outline and Outline prompt.
- A native test on the macOS VM with a signed build covers a recording with the virtual microphone: the outline appears, updates, collapses, turns off, and shows after Stop.

### Definition of Done

- Each requirement has a test or a native check.
- The maintainer accepted the U10 build.
- The PR is ready to merge. The idea file moves to `done/` after the merge.
