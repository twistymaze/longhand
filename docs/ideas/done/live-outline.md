---
title: Live outline during recording
description: "An optional outline of the discussion so far, below My Notes, that the summary model updates while a note records"
area: transcript-and-summary
added: 2026-12-21
source: "the user, inspired by Shorthand, in the live outline brainstorm of 2026-12-21"
related: [ask-about-the-note-while-recording]
plan: docs/plans/2026-12-21-1734-feat-live-outline-plan.md
---

# Live outline during recording

## Idea
While a note records, a pane below My Notes shows topics, bullets and collapsed detail. The detail of the current bullet is open. Each note type has a switch and an outline prompt.

## Why
The user wants to catch up after a distraction in a meeting, and to look back in a long RPG session, without a wait for the final summary.

## Notes / Current state
The [plan](../../plans/2026-12-21-1734-feat-live-outline-plan.md) has the requirements.

## Outcome

After comparing the [Live Outline experiment](https://github.com/twistymaze/longhand/pull/147) with [Live Summary](../../plans/2026-12-23-0631-feat-live-summary-plan.md), the maintainer chose Live Summary. [PR #148](https://github.com/twistymaze/longhand/pull/148) shipped the catch-up pane below My Notes as a rolling draft. After Stop, Longhand generates the final summary from the complete transcript.
