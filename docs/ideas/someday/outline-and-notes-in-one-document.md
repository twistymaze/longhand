---
title: The outline and my notes in one document
description: "The live outline and the user's typing share one document, so the user can add to the outline as it grows"
area: transcript-and-summary
added: 2026-12-21
source: "the live outline brainstorm of 2026-12-21"
related: [live-outline]
---

# The outline and my notes in one document

## Idea
An optional mode in which the model writes the outline into the note while the user types. The user adds text below the topics and bullets of the outline.

## Why
The user wants the model to write the main topics and to add their own notes to them. The first version of the [live outline](../done/live-outline.md) keeps the two apart.

## Notes / Current state
- The main question: what occurs when the model wants to change a bullet that the user edited, or remove one that has the user's text below it?
- Shorthand writes only inside a marked section of the note and never touches text outside it.
- The Notes tab already protects typed text from changes that a sync delivers (`src/session/NotesTab.tsx`).
