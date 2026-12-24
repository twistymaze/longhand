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
- **Open blockers** — None.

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