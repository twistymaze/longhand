---
title: A separate model for the live outline
description: "An optional setting to use a faster or cheaper model for the live outline than for the final summary"
area: transcript-and-summary
added: 2026-12-21
source: "the live outline brainstorm of 2026-12-21"
related: [live-outline]
---

# A separate model for the live outline

## Idea
AI Provider gets an optional outline model from the same provider. The outline uses the summary model unless the user sets this one.

## Why
The outline runs many times in a meeting. A faster or cheaper model can be sufficient for it, while the final summary keeps a stronger model.

## Notes / Current state
The first version of the [live outline](../next/live-outline.md) always uses the summary model, to keep Settings simple.
