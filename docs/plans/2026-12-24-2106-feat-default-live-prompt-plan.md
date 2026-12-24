---
title: Default Live Prompt - Plan
date: 2026-12-24
type: feat
topic: default-live-prompt
artifact_contract: ce-unified-plan/v1
product_contract_source: ce-brainstorm
execution: code
---

# Default Live Prompt

## Goal Capsule

- **Objective** — Choose a live summary prompt once for the library and configure only the exceptions.
- **Authority** — The Product Contract below records the maintainer's confirmed scope.
- **Means** — Resolve the shared choice and type override when the worker reads settings (KTD1–KTD3).
- **Delivery** — The implementer verifies and ships one patch feature PR. The maintainer merges it.
- **Stop** — Report conflicts with the confirmed Product Contract before changing scope.

---

## Product Contract

### Summary

Add a shared Default live prompt to Recording. Each note type can follow that setting, follow its own final prompt, or use a specific prompt.

### Problem Frame

Today a user who wants brief live updates and detailed final summaries must select the brief prompt on every type. Each new type adds another setting to remember.

### Requirements

**Settings**

- R1. In Settings → Recording, place Default live prompt beside Live Summary. Offer Same as final and the existing built-in and custom summary prompts.
- R2. In Types and Tags, offer Default, Same as final and the same named choices under Live prompt for every type, including General. Show the current shared choice in the Default label.
- R3. Keep prompt selection independent of the Live Summary switch and the final summary settings.

**Which prompt runs**

- R4. At the start of a recording, resolve Default from the current shared setting. A named choice on the type takes precedence even if it matches the shared choice.
- R5. At either level, Same as final uses the effective final prompt for that note type.

```mermaid
flowchart TD
    T{Type live prompt} -->|Default| S{Default live prompt}
    T -->|Same as final| F[Final prompt for this type]
    S -->|Same as final| F
    T -->|Named| N[Prompt selected on type]
    S -->|Named| L[Prompt selected in Recording]
```

**Existing libraries and changes**

- R6. Start the shared choice at Same as final in new and upgraded libraries.
- R7. Use Default for new types and existing types without a named live prompt. Keep existing named overrides.
- R8. Apply Longhand's shared settings rules to both choices, including persistence across restarts and compatibility with older computers sharing the folder.
- R9. When a user deletes a custom prompt in Longhand, reset each affected live choice to its initial setting per R6–R7. Show the resulting fallback in the deletion confirmation.

### Key Decisions

- **Upgrade behavior (R6–R7).** Longhand stores an untouched choice and Same as final identically. Making both inherit lets users change all those types at once. (session-settled: user-approved — chosen over pinning existing types to Same as final: pinning would require editing each type.)

### Key Flows

- F1. **Set a library preference** (R1–R5). A user selects Play-by-play summary in Recording, opens General in Types and Tags, and sees Default (Play-by-play summary). The next live summary uses Play-by-play.
- F2. **Make an exception** (R2–R5). The user sets Interviews to Same as final. After the user changes the library choice, Interviews still follows its final prompt. Selecting Default restores inheritance.

### Acceptance Examples

- AE1. **Upgrade** (R4–R8). Given General with no override and Work with a custom live prompt, upgrade and change the shared prompt. After restart, General uses the new choice and Work uses its custom prompt.
- AE2. **Equal choices** (R2–R5). Given a type explicitly set to the current shared prompt, change the shared prompt. The type keeps its named choice. A new type follows the new shared choice.
- AE3. **Different final prompts** (R3–R5). With Same as final shared, two inheriting types with different final prompts use their respective prompts. Change the shared live choice to Play-by-play. Both now use it during recording and still use their respective final prompts after Stop.
- AE4. **Deletion** (R9). Delete a custom type override while Recording specifies Topic summary. The type now inherits Topic summary. Deleting a custom shared choice instead makes inheriting types follow their respective final prompts.

---

## Planning Contract

### Key Technical Decisions

- KTD1. Keep schema 1. Store the library choice in `default_live_prompt_id`. Absence and null mean Same as final. Write null to reset. Store a named prompt by its nonempty ID. This lets older builds preserve the key when they patch another field.
- KTD2. Keep the existing type field `live_prompt_id`. Omission or null means Default per R6–R7. An empty string means explicit Same as final. A nonempty string remains a named choice. (session-settled: user-approved — chosen over pinning existing types to Same as final: pinning would require editing each type.) The approval covers inheritance. The encoding is a technical choice. The prompt file reader treats an empty ID as absent. Older builds fall back to final because the empty string cannot resolve or match a cached file. A second flag could survive an older writer that sets and later clears a named choice.
- KTD3. Resolve the saved choice in Rust whenever the worker reads inputs. Compare the effective prompt as today. Copying the shared ID into type rows would lose AE2. Keep named references in the shared prompt cache even when only Recording uses them. Exclude the empty string from live ID lookups.
- KTD4. Use the existing shared writer and prompt list. The app and the longhand-notes skill edit the same settings. The skill can inspect choices and edit files. The app controls recordings and provider requests.

### Assumptions

A fresh install starts with null. Changing folders copies existing preferences into an empty folder under the usual join rules. A destination with its own settings wins.

Older builds keep their existing execution rules. They ignore the shared key and use final for an omitted or unresolved live ID. They can show Same as final for an inheriting type. An explicit reset in that UI removes the ID, which a new build reads as Default. An older build can delete a custom prompt without clearing a new shared reference. Apply the existing missing-file rules when a new build next reads it.

When only the settings JSON fails to parse, Longhand still allows prompt deletion. When a reset is unsafe, explain that the saved choice can remain. If Longhand cannot identify another file, it can still use a cached copy. A live choice that stops resolving falls back to the effective final prompt until normal repair clears the reference. If the write fails after removal, report that the file was removed and the reset failed. Refresh the view and retain the normal repair path.

### Scope Boundaries

- Keep the existing sync grace period. A new cleanup job could erase a choice during a rename. Revisit only if the sync contract changes.
- Keep inherited rows free of copied IDs. Older builds cannot distinguish such a copy from a pin. Revisit if those builds gain a separate inheritance signal.

### High-Level Technical Design

These sketches show behavior. The implementation can follow the existing module boundaries.

- **Components** — Recording and Types and Tags → Tauri settings commands → shared manager → storage folder ← longhand-notes.
- **Save** — validate against the current folder → patch the latest settings under the writer lock → refresh the snapshot → notify settings readers.
- **Read** — shared file and prompt cache → Settings → worker inputs → live request. Processing reads the final prompt independently.
- **Choice transitions** — Default ↔ Same as final ↔ named ↔ Default. Only a type supports all three. Deleting a named choice resets that level.
- **Missing file** — available → immediate fallback with ID retained → eligible for cleanup after the grace period → cleared on a qualifying save. Return of the ID before cleanup restores the file. An ID never seen locally stays pending. Keep existing cache rules for partial files, conflicts, uncertain identity and oversized prompts.
- **Selection** — explicit final → effective final. Named type → its prompt. Otherwise → shared named prompt or effective final. For a selected ID that cannot resolve, use effective final until the ID resolves or clears.
- **Switch** — off → save the choice without sending. On → use the resolved prompt under existing disclosure and recording controls.
- **Command choices** — Recording accepts final or a named ID. Type edits accept inherit, final or a named ID. Separate the choice from the display name and availability.

---

## Implementation Units

Work in order on one branch. For each unit, run the new regression tests first, then the affected suite. Commit each unit.

### U1. Store and repair live choices

**Goal and requirements** — Preserve choices across upgrade, restart, sync and deletion (R6–R9, AE1, AE4, KTD1–KTD3).

**Files** — `crates/shared-settings/src/{file,note_types,view,prompts}.rs`, its tests, and exhaustive consumers of `SharedValue` in the app and `crates/library/tests/skill_drift.rs`.

**Approach** — Add the key, fresh-install default, optional field, unknown-value handling and patch variant. Decode the type field in one place. Include shared IDs in the reference iterator used for lookup, cache retention and missing detection. Extend `patch_without_prompts` for both explicit deletion and delayed repair. Patch only matching references. Clear the shared ID independently of whether type definitions permit edits. Preserve type extras, legacy projections and concurrent unrelated changes. Follow [shared settings rules](../solutions/integration-issues/shared-settings-in-a-synced-folder-rules.md).

**Test scenarios** — Read a legacy library without writing. Round-trip a new key and all three type choices through an unrelated older-style edit. Verify unknown values survive. Confirm a shared-only custom prompt resolves and uses the last copy for a partial file. Check immediate fallback during a rename gap. Run two-computer cases for type rename and merge, pending sync, an unseen ID, return before cleanup, cleanup after the wait, and simultaneous shared, type and final deletion. Check that a failed reset preserves the saved references. Delete a shared prompt with malformed settings and an unidentified file. Check that the cache supplies the prompt until the scan confirms its absence. Check read-only and malformed files remain intact. Simulate a legacy rename that drops the old type override and verify the new type inherits.

**Verification** — `cargo test -p shared-settings`. Compare raw fields and resolved IDs.

### U2. Apply the current choice to live work

**Goal and requirements** — Resolve each type independently at start and during recording (R3–R9, F1–F2, AE1–AE4, KTD1–KTD4).

**Files** — `src-tauri/src/managers/{settings,shared,live_summary/worker}.rs`, `src-tauri/src/commands/settings.rs`, `src-tauri/src/lib.rs`, generated `src/bindings.ts` and affected fixtures.

**Approach** — Carry the shared choice through defaults, folder joins and Settings snapshots. Follow `activate_prompt` and `shared_change` for a validated setter. Extend the type command and list to return the saved choice even when its file is unavailable. Keep the effective type and General rules, including the switch guard on unresolved definitions. Resolve in `live_summary_prompt_for_type` through the prompt map and `summary_prompt_for_type`. Keep the worker's comparison, cancellation and preflight checks. Before removal, compare the confirmed effects with the latest settings under the writer lock. If the affected choices or fallback changed, leave the file intact and return the new effects for confirmation. If cleanup fails after removal, report both outcomes and refresh the snapshot without retrying removal.

**Test scenarios** — Exercise AE1–AE3 with General, a folder-only type and named types. Check joins with a fresh folder, a seeded folder and existing settings. Force a settings write failure after removal. Check the error, the single removal and the refreshed snapshot. Test an explicit final pin, a missing named choice, malformed type rows, and a rejected stale ID. Change the shared choice during a pending request. Verify the worker rejects stale work and rebuilds for a changed effective prompt, including new text under the same ID. Keep a draft for an equal prompt or unaffected override. Verify a switched-off type stays off and Stop uses the final prompt.

**Verification** — Run `cargo test -p longhand` for shared, settings, live summary and binding export tests. Check generated bindings match the Rust commands.

### U3. Show the saved choice and deletion fallback

**Goal and requirements** — Make both choices editable and show what deletion changes (R1–R5, R9, F1–F2, AE2–AE4, KTD2–KTD4).

**Files** — `src/settings/{Recording,TypesAndTags,SettingsWindow,Prompts}.tsx`, related Vitest tests and fixtures, and the General fallback in `src/lib/Labels.tsx`.

**Approach** — Reuse the native select pattern and current summary prompt catalog. Keep the picker available with Live Summary off. Give menu actions distinct values from arbitrary prompt IDs. When a prompt name matches an action, give it a unique display label in both menus, the inherited label and the confirmation. Keep its saved name. Show Default with the shared name, or Same as final in parentheses. Clarify the final default in Types and Tags and point the Prompts footer to Recording. Refresh after sync and local edits. Discard stale list reads. Show cached names or an unavailable choice. Respect read-only and pending saves. For deletion, count direct type users once and describe each applicable fallback, including a shared choice with zero direct type users. If the type list fails to load, use conditional fallback wording. Ask again when the command reports a change to the effects.

**Test scenarios** — Select each option by keyboard in General and another type. Verify F1–F2 and equal-ID labels after refresh. Check reversed read completion, renamed prompts, long names, failed saves, read-only state and option value collisions. Select a custom prompt named Same as final and check the visible and accessible labels after refresh. Cancel and confirm shared-only, type-only and combined deletions. Sync a new shared assignment while the confirmation is open. Verify that the file stays until the user confirms the new effects. Check the final fallback text and the live labels after deletion. Verify the conditional explanation when settings cannot change. After a failed reset, reload the list and keep the error visible.

**Verification** — Run affected Vitest suites and `npm run typecheck`. Verify actual menu behavior in the signed app.

### U4. Keep file edits compatible

**Goal and requirements** — Let agents preserve and check the same choices (R3–R9, AE1–AE4, KTD1–KTD4).

**Files** — `plugins/longhand/skills/longhand-notes/references/{settings,types,prompts}.md`, `scripts/{_longhand,check}.py` and tests under that skill, `crates/library/tests/{skill_drift,test_storage_folder}.rs` and affected synthetic test data.

**Approach** — Document saved and effective choices, older readers and cleanup limits. Update key recognition, reference validation and deletion comparisons. Exercise the new field in the complete settings sample. Regenerate the synthetic folder with the real writer if its bytes change. Update the related glossary entries on main per the docs rule.

**Test scenarios** — Compare snapshots before and after changing just the shared prompt. Accept explicit final, inherited and named choices. Reject newly invalid references while preserving pending IDs and unknown keys. Check deletion reports for both levels against AE4.

**Verification** — Run both library integration tests and the skill tests on Python 3.9 and current Python through uv.

---

## Verification Contract

- Follow [Checks and CI](../development-workflow.md#checks-and-ci) and [Before a PR](../development-workflow.md#before-a-pr). Run workspace tests, all-target Clippy with warnings denied, formatting, typecheck, frontend and script suites, Windows lint, timing and applicable licence checks. Run the rule checks alone on a clean committed tree.
- Record F1–F2 and deletion in a signed macOS build with a synthetic library. Restart and verify inheritance and a named exception. Use a local test provider and virtual input to distinguish live and final requests. Change the shared prompt during recording. Check the next live request and the final request after Stop.
- Verify the plugin on a copy of the same settings. Keep test recordings and transcripts out of the repository.

---

## Definition of Done

All four units pass their checks and AE1–AE4 hold. Review the same change for simplification and correctness, address confirmed findings and repeat affected checks. Provide native evidence and a notarized ZIP with Mac Studio steps. Leave one patch feature PR ready for the maintainer to merge.
